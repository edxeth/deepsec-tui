//! The settings of one command on its way through the flow:
//! Model -> Thinking -> Settings -> Review.

use std::ffi::OsString;

use crate::deepsec::{self, CommandId, FieldError, ModelUse, ThinkingLevel, Values};

/// A Pi model chosen in the model step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: String,
    pub id: String,
    /// Display name from the catalog, when it differs from the id.
    pub name: Option<String>,
}

impl ModelChoice {
    /// provider/id, as --model takes it.
    pub fn slug(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// Who owns the `ai-provider` value of a draft (the provider pin).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProviderPin {
    /// deepsec-tui did not set it: the value, if any, is the user's (typed
    /// or from a preset).
    #[default]
    No,
    /// deepsec-tui set it to the picked model's provider; it follows the
    /// model and is never saved in presets.
    Auto,
    /// The user cleared the field; deepsec-tui does not set it again.
    Declined,
}

/// The id of the provider of Vercel AI Gateway in Pi's catalog.
pub const GATEWAY: &str = "vercel-ai-gateway";

/// The field that pins the provider.
pub const AI_PROVIDER: &str = "ai-provider";

/// How the form and the Review mark the provider pin.
pub const PINNED: &str = "set by deepsec-tui";

/// The recipe a draft was opened from (screens::recipes::open_recipe).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeRef {
    /// The recipe id (deepsec::recipe_ids); for a stopped change check
    /// whose files deepsec lists itself, `rerun-direct`.
    pub id: String,
    /// The file set the launch lists again and writes to the list file
    /// (`files-from`), when the recipe passes one. The draft never holds
    /// `files-from` itself: the launch fills it.
    pub file_set: Option<deepsec::FileSet>,
}

/// The files of a file-set recipe as the user saw them: the one count
/// every screen shows (from `guidance::SetList`), so Home, the hints list,
/// the recipes screen, the settings and the Review never disagree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecipeFiles {
    /// The files this run passes (`SetList::to_check`, at most
    /// [deepsec::FAILED_LIMIT]), raw bytes, relative to the code folder.
    pub names: Vec<Vec<u8>>,
    /// The files the check passes over all its runs
    /// (`SetList::to_check_total`); the reminder's count.
    pub total: usize,
    /// Files never passed, with the reason (`SetList::left_out`).
    pub left_out: Vec<LeftOut>,
}

/// A file never passed (raw name) and the reason in plain words.
pub type LeftOut = (Vec<u8>, String);

impl RecipeFiles {
    /// The files of a set as the guidance computed it.
    pub fn of(set: &crate::app::guidance::SetList) -> RecipeFiles {
        let raw = |p: &std::path::Path| p.as_os_str().as_encoded_bytes().to_vec();
        RecipeFiles {
            names: set.to_check.iter().map(|p| raw(p)).collect(),
            total: set.to_check_total,
            left_out: set
                .left_out
                .iter()
                .map(|(p, why)| (raw(p), why.clone()))
                .collect(),
        }
    }

    /// Files as a test hands them over: all passed, nothing left out.
    #[cfg(test)]
    pub fn listed(names: &[&[u8]]) -> RecipeFiles {
        RecipeFiles {
            names: names.iter().map(|n| n.to_vec()).collect(),
            total: names.len(),
            left_out: Vec::new(),
        }
    }

    /// The names deepsec reads back as the same path, and every name left
    /// out with its reason: [RecipeFiles::left_out] plus any name of
    /// `names` a list cannot carry.
    pub fn split(&self) -> (Vec<Vec<u8>>, Vec<LeftOut>) {
        let mut seen = std::collections::BTreeSet::new();
        let mut fit = Vec::new();
        let mut left = self.left_out.clone();
        for n in &self.names {
            if !seen.insert(n.as_slice()) {
                continue;
            }
            match deepsec::list_line_unfit(n) {
                Some(u) => left.push((n.clone(), u.words().to_string())),
                None => fit.push(n.clone()),
            }
        }
        (fit, left)
    }

    /// Files the check leaves for its next runs (over the per-run cut).
    pub fn later(&self) -> usize {
        self.total.saturating_sub(self.names.len())
    }

    /// The Review's volume line for a check that needs more than one run
    /// (plan v2, B): "212 files to read: 50 in this run, about 5 runs in
    /// all.", and for the push and branch checks why smaller pieces keep a
    /// check small. "about": the list is made again at each run. No money
    /// estimate (costs are often unreported or from another model). `None`
    /// for a single run.
    pub fn volume(&self, set: deepsec::FileSet) -> Option<String> {
        let later = self.later();
        if later == 0 {
            return None;
        }
        let (fit, _) = self.split();
        let runs = 1 + later.div_ceil(deepsec::FAILED_LIMIT);
        let mut line = format!(
            "{} files to read: {} in this run, about {runs} runs in all.",
            fit.len() + later,
            fit.len()
        );
        match set {
            deepsec::FileSet::Unpushed => line.push_str(
                " A push this large reads every touched file; pushing in smaller pieces keeps each check small.",
            ),
            deepsec::FileSet::Branch => line.push_str(
                " A branch this large reads every touched file; smaller branches keep each check small.",
            ),
            _ => {}
        }
        Some(line)
    }

    /// The count in words: "3 files", or "50 of 120 files (at most 50 a
    /// run; run it again for the next)", with the names left out.
    pub fn words(&self) -> String {
        let (fit, left) = self.split();
        let total = fit.len() + self.later();
        let mut s = if total > fit.len() {
            format!(
                "{} of {total} files (at most {} a run; run it again for the next)",
                fit.len(),
                deepsec::FAILED_LIMIT
            )
        } else if fit.len() == 1 {
            "1 file".to_string()
        } else {
            format!("{} files", fit.len())
        };
        if !left.is_empty() {
            s.push_str(&format!("; {} left out", left.len()));
        }
        s
    }
}

/// Command, model step and form values. The form map follows the shared
/// contract: field id -> raw text; a missing key means deepsec default.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub command: CommandId,
    pub model: Option<ModelChoice>,
    pub thinking: Option<ThinkingLevel>,
    pub values: Values,
    /// Whether values["ai-provider"] is deepsec-tui's provider pin.
    pub pin: ProviderPin,
    /// enrich: the git facts the user confirmed on the Review, set only on
    /// the draft the Review launches; the launch reads them again and
    /// refuses a difference.
    pub git: Option<crate::app::git_scope::Confirmed>,
    /// Set when a recipe opened this draft. Such a launch is not recorded
    /// as last-used settings, and the recipe's own values never reach the
    /// presets file.
    pub recipe: Option<RecipeRef>,
    /// The files the user saw when the recipe opened, for a recipe with a
    /// file set; the launch compares the list it makes again with
    /// `names`.
    pub recipe_files: Option<RecipeFiles>,
    /// A file-set recipe: the files listed again in the background when
    /// Run was pressed (`crate::app::launch::list::check_job`), set only
    /// on the draft the Review launches; the launch writes the list from
    /// it and never lists on the interface thread.
    pub files_checked: Option<Box<crate::app::launch::list::FilesChecked>>,
    /// A re-run of a stopped run whose record holds no thinking level: the
    /// Review says the level falls back to deepsec's default (final gate
    /// D9).
    pub thinking_unrecorded: bool,
}

impl Draft {
    /// Whether a recipe computes this draft's file list (passed at launch).
    pub fn recipe_lists_files(&self) -> bool {
        self.recipe.as_ref().is_some_and(|r| r.file_set.is_some())
    }

    /// Whether the files to read are chosen: by the recipe's list or by a
    /// file option in the values (process in direct mode).
    pub fn files_chosen(&self) -> bool {
        self.recipe_lists_files() || crate::deepsec::files_chosen(&self.values)
    }

    pub fn new(command: CommandId) -> Self {
        Draft {
            command,
            model: None,
            thinking: None,
            values: Values::new(),
            pin: ProviderPin::No,
            git: None,
            recipe: None,
            recipe_files: None,
            files_checked: None,
            thinking_unrecorded: false,
        }
    }

    /// Whether --ai-provider pins the model's own provider for this command.
    /// It does for the Pi model runs process and revalidate: resolvePiModel
    /// (deepsec 2.3.16 cli.mjs 70261-70289) uses the direct model when
    /// cfg.aiProvider names its provider, and otherwise prefers a Vercel AI
    /// Gateway copy of the model. On init and setup the flag only names the
    /// provider of --model-auth direct or custom, and alone it makes setup
    /// take a route from the command line whose mode defaults to gateway
    /// (modelRouteFromCli, 85386-85411; 85522-85526), so it is not set there.
    pub fn pins_provider(&self) -> bool {
        let spec = self.command.spec();
        spec.model == ModelUse::Pi && !spec.takes_over_terminal && spec.field(AI_PROVIDER).is_some()
    }

    /// The provider pin (user decision 2026-11-25): set ai-provider to the
    /// picked model's provider, visibly, where it pins (pins_provider);
    /// not when the user set a base URL or a provider, cleared the field
    /// (Declined), picked a model of Vercel AI Gateway itself, or when the
    /// workspace config sets an AI route (config_route: its provider would
    /// be replaced). A pin set before follows the model. Call it after
    /// every change of the model or of a value.
    pub fn sync_provider_pin(&mut self, config_route: bool) {
        if !self.pins_provider() || self.pin == ProviderPin::Declined {
            return;
        }
        if self.pin == ProviderPin::Auto {
            self.values.remove(AI_PROVIDER);
            self.pin = ProviderPin::No;
        }
        let set = |k: &str| self.values.get(k).is_some_and(|v| !v.is_empty());
        if set(AI_PROVIDER) || set("ai-base-url") || config_route {
            return;
        }
        if let Some(m) = self.model.as_ref().filter(|m| m.provider != GATEWAY) {
            self.values.insert(AI_PROVIDER.into(), m.provider.clone());
            self.pin = ProviderPin::Auto;
        }
    }

    /// Whether the value of field id is deepsec-tui's provider pin.
    pub fn is_pinned(&self, id: &str) -> bool {
        id == AI_PROVIDER && self.pin == ProviderPin::Auto
    }

    /// The values the user set: every value except deepsec-tui's provider
    /// pin. Presets save these (the pin is derived from the model when the
    /// preset is loaded), and they are the changes q asks about.
    pub fn user_values(&self) -> Values {
        let mut v = self.values.clone();
        if self.pin == ProviderPin::Auto {
            v.remove(AI_PROVIDER);
        }
        v
    }

    pub fn uses_model(&self) -> bool {
        self.command.spec().model == ModelUse::Pi
    }

    pub fn model_slug(&self) -> Option<String> {
        self.model.as_ref().map(ModelChoice::slug)
    }

    /// Everything deepsec::validate_launch reports for this draft.
    pub fn errors(&self) -> Vec<FieldError> {
        let slug = self.model_slug();
        deepsec::validate_launch(self.command, slug.as_deref(), self.thinking, &self.values)
            .err()
            .unwrap_or_default()
    }

    /// The argument vector (without the program name).
    pub fn argv(&self) -> Result<Vec<OsString>, Vec<FieldError>> {
        let slug = self.model_slug();
        deepsec::argv(self.command, slug.as_deref(), self.thinking, &self.values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: usize, total: usize) -> RecipeFiles {
        RecipeFiles {
            names: (0..names)
                .map(|i| format!("src/f{i}.ts").into_bytes())
                .collect(),
            total,
            left_out: Vec::new(),
        }
    }

    // Plan v2 B: a check that needs more than one run says how many files
    // it reads in all, the 50 of this run and the runs in all; the push and
    // branch checks add why smaller pieces keep a check small. No dollar
    // estimate, and nothing for a single run.
    #[test]
    fn the_volume_line_shows_exactly_when_a_check_needs_more_than_one_run() {
        use deepsec::FileSet;
        assert_eq!(
            files(50, 212).volume(FileSet::Unpushed).as_deref(),
            Some(
                "212 files to read: 50 in this run, about 5 runs in all. A push this large reads every touched file; pushing in smaller pieces keeps each check small."
            )
        );
        assert_eq!(
            files(50, 212).volume(FileSet::Branch).as_deref(),
            Some(
                "212 files to read: 50 in this run, about 5 runs in all. A branch this large reads every touched file; smaller branches keep each check small."
            )
        );
        assert_eq!(
            files(50, 51).volume(FileSet::Uncommitted).as_deref(),
            Some("51 files to read: 50 in this run, about 2 runs in all.")
        );
        for set in [FileSet::Unpushed, FileSet::Branch, FileSet::Staged] {
            assert_eq!(files(50, 50).volume(set), None, "{set:?}");
            assert_eq!(files(3, 3).volume(set), None, "{set:?}");
        }
        for set in [FileSet::Unpushed, FileSet::Branch, FileSet::Uncommitted] {
            let line = files(50, 120).volume(set).unwrap();
            assert!(!line.contains('$'), "{line}");
        }
    }

    fn picked(command: CommandId, provider: &str) -> Draft {
        let mut d = Draft::new(command);
        d.model = Some(ModelChoice {
            provider: provider.into(),
            id: "m1".into(),
            name: None,
        });
        d
    }

    // User decision 2026-11-25: where --ai-provider pins (process,
    // revalidate) deepsec-tui sets it to the picked model's provider; not
    // with a base URL, another provider, a declined pin, a gateway model or
    // a config route; never on init, setup or triage.
    #[test]
    fn provider_pin_rules() {
        for cmd in [CommandId::Process, CommandId::Revalidate] {
            let mut d = picked(cmd, "zai");
            d.sync_provider_pin(false);
            assert_eq!(d.values.get(AI_PROVIDER).map(String::as_str), Some("zai"));
            assert!(d.is_pinned(AI_PROVIDER));
            assert!(d.user_values().is_empty());
            // It follows the model.
            d.model.as_mut().unwrap().provider = "beta".into();
            d.sync_provider_pin(false);
            assert_eq!(d.values.get(AI_PROVIDER).map(String::as_str), Some("beta"));
            // A base URL replaces it.
            d.values
                .insert("ai-base-url".into(), "https://x.invalid".into());
            d.sync_provider_pin(false);
            assert_eq!(d.values.get(AI_PROVIDER), None);
        }
        for cmd in [CommandId::Init, CommandId::Setup, CommandId::Triage] {
            let mut d = picked(cmd, "zai");
            d.sync_provider_pin(false);
            assert_eq!(d.values.get(AI_PROVIDER), None, "{cmd:?}");
        }
        let mut d = picked(CommandId::Process, GATEWAY);
        d.sync_provider_pin(false);
        assert_eq!(d.values.get(AI_PROVIDER), None);
        let mut d = picked(CommandId::Process, "zai");
        d.sync_provider_pin(true);
        assert_eq!(d.values.get(AI_PROVIDER), None);
        let mut d = picked(CommandId::Process, "zai");
        d.values.insert(AI_PROVIDER.into(), "other".into());
        d.sync_provider_pin(false);
        assert_eq!(d.values.get(AI_PROVIDER).map(String::as_str), Some("other"));
        assert!(!d.is_pinned(AI_PROVIDER));
        assert_eq!(d.user_values().len(), 1);
        let mut d = picked(CommandId::Process, "zai");
        d.pin = ProviderPin::Declined;
        d.sync_provider_pin(false);
        assert_eq!(d.values.get(AI_PROVIDER), None);
    }
}
