//! The three error screens that name the fix (DESIGN.md §8.10): no Pi
//! config, no workspace, deepsec not installed.

use std::path::PathBuf;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::ctx::{Ctx, PiState, ProgramLookup, program_exists};
use crate::app::draft::Draft;
use crate::app::keys::KeyId;
use crate::app::screen::{Action, Msg, Screen};
use crate::config;
use crate::deepsec::CommandId;
use crate::ui::clean::{CleanText, clean, clean_line};
use crate::ui::widgets::{draw_error_scrolled, tilde};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// No Pi config, or one that cannot be used (message).
    Pi {
        missing_at: Option<PathBuf>,
        message: Option<String>,
    },
    /// A Pi config that offers no enabled chat model (DESIGN.md §8.10).
    NoModels {
        agent_dir: PathBuf,
    },
    NoWorkspace {
        start: PathBuf,
    },
    /// deepsec cannot be started: not on PATH (None), or found only
    /// through relative or empty PATH entries (their names, as written).
    NoDeepsec {
        only_relative: Option<Vec<String>>,
    },
}

pub struct ErrorScreen {
    pub kind: ErrorKind,
    /// Shown for a command that needs it (enter goes back), not at start
    /// (enter continues to Home).
    from_command: bool,
    checking: bool,
    scroll: usize,
    max_scroll: usize,
}

struct PiReloaded(PiState);

impl ErrorScreen {
    pub fn pi(ctx: &Ctx, from_command: bool) -> Self {
        let kind = match &ctx.pi {
            PiState::Missing { agent_dir } => ErrorKind::Pi {
                missing_at: Some(agent_dir.clone()),
                message: None,
            },
            PiState::NoModels { agent_dir } => ErrorKind::NoModels {
                agent_dir: agent_dir.clone(),
            },
            PiState::Failed { message } => ErrorKind::Pi {
                missing_at: None,
                message: Some(message.clone()),
            },
            PiState::Loaded(_) => ErrorKind::Pi {
                missing_at: None,
                message: None,
            },
        };
        ErrorScreen {
            kind,
            from_command,
            checking: false,
            scroll: 0,
            max_scroll: 0,
        }
    }

    pub fn no_workspace(ctx: &Ctx, at_start: bool) -> Self {
        ErrorScreen {
            kind: ErrorKind::NoWorkspace {
                start: ctx.start_dir.clone(),
            },
            from_command: !at_start,
            checking: false,
            scroll: 0,
            max_scroll: 0,
        }
    }

    pub fn no_deepsec(ctx: &Ctx) -> Self {
        ErrorScreen {
            kind: Self::deepsec_kind(ctx),
            from_command: false,
            checking: false,
            scroll: 0,
            max_scroll: 0,
        }
    }

    fn deepsec_kind(ctx: &Ctx) -> ErrorKind {
        match ctx.program_lookup() {
            ProgramLookup::OnlyRelative(entries) => ErrorKind::NoDeepsec {
                only_relative: Some(entries),
            },
            _ => ErrorKind::NoDeepsec {
                only_relative: None,
            },
        }
    }

    fn texts(&self) -> (&'static str, String, Vec<String>) {
        // Paths and error text come from outside: cleaned before drawing.
        let tilde = |p: &std::path::Path| clean_line(&tilde(p), false).into_string();
        match &self.kind {
            ErrorKind::Pi { missing_at: Some(dir), .. } => (
                "No Pi config found",
                format!("deepsec-tui reads providers and models from Pi. There is no Pi config at {}.", tilde(dir)),
                vec![
                    "Run pi once; it creates the config.".into(),
                    "Or start deepsec-tui with --agent-dir <folder> if your Pi config is somewhere else.".into(),
                    if self.from_command {
                        "This command needs a model. Commands that need no model (scan, report, export, status, metrics, findings) work without it: esc goes back.".into()
                    } else {
                        "Commands that need no model (scan, report, export, status, metrics, findings) work without it: enter continues.".into()
                    },
                ],
            ),
            ErrorKind::Pi { message, .. } => (
                "The Pi config cannot be used",
                format!(
                    "deepsec-tui reads providers and models from Pi, and reading them failed: {}",
                    clean_line(message.as_deref().unwrap_or("unknown error"), false)
                ),
                vec![
                    "Fix the file and setting named above, then press r to check again.".into(),
                    if self.from_command {
                        "This command needs a model; esc goes back.".into()
                    } else {
                        "Commands that need no model (scan, report, export, status, metrics, findings) work without it: enter continues.".into()
                    },
                ],
            ),
            ErrorKind::NoModels { agent_dir } => (
                "No models in your Pi config",
                format!("Pi found no enabled models in {}.", tilde(agent_dir)),
                vec![
                    "Check enabledModels in settings.json, then press r.".into(),
                    if self.from_command {
                        "This command needs a model; esc goes back.".into()
                    } else {
                        "Commands that need no model still work: enter continues.".into()
                    },
                ],
            ),
            ErrorKind::NoWorkspace { start } => (
                "No deepsec workspace here",
                format!(
                    "deepsec-tui looked in {} and in every folder above it for deepsec.config.ts (or .mjs, .js, .cjs), or a .deepsec folder holding one or a data folder, and found none.",
                    tilde(start)
                ),
                vec![
                    "Start deepsec-tui inside a folder that has a .deepsec workspace, or one of its parents.".into(),
                    "Or set one up here with init (uses AI, costs money): enter opens init, starting with its model step.".into(),
                ],
            ),
            ErrorKind::NoDeepsec {
                only_relative: Some(entries),
            } => {
                let shown: Vec<String> = entries
                    .iter()
                    .map(|e| {
                        if e.is_empty() {
                            "an empty entry (a leading, trailing or doubled :)".to_string()
                        } else {
                            format!("the relative entry {}", clean_line(e, false))
                        }
                    })
                    .collect();
                (
                    "deepsec is only on a relative PATH entry",
                    format!(
                        "deepsec was found only through {} in PATH. Such an entry points into whatever folder deepsec runs in, so deepsec-tui does not use it. Nothing was started.",
                        shown.join(" and ")
                    ),
                    vec![
                        "Put the folder that holds deepsec on PATH as an absolute path, or install deepsec: npm install -g deepsec".into(),
                        "Remove relative and empty entries from PATH.".into(),
                        "Then press r to check again, or restart deepsec-tui.".into(),
                    ],
                )
            }
            ErrorKind::NoDeepsec { only_relative: None } => (
                "deepsec is not installed",
                "The command deepsec is not on your PATH, so nothing can run. Nothing was started.".into(),
                vec![
                    "Install it: npm install -g deepsec".into(),
                    "Then press r to check again, or restart deepsec-tui.".into(),
                ],
            ),
        }
    }
}

impl ErrorScreen {
    fn keys_base(&self) -> Vec<KeyId> {
        match self.kind {
            ErrorKind::Pi { .. } | ErrorKind::NoModels { .. } if self.from_command => {
                vec![KeyId::Retry, KeyId::Back, KeyId::Quit]
            }
            ErrorKind::Pi { .. } | ErrorKind::NoModels { .. } => {
                vec![KeyId::Cont, KeyId::Retry, KeyId::Quit]
            }
            ErrorKind::NoWorkspace { .. } => vec![KeyId::OpenInit, KeyId::Back, KeyId::Quit],
            ErrorKind::NoDeepsec { .. } => vec![KeyId::Retry, KeyId::Quit],
        }
    }

    fn on_key_base(&mut self, key: KeyId, ctx: &Ctx) -> Action {
        match (key, &self.kind) {
            (KeyId::Back, _) | (KeyId::Cont, ErrorKind::Pi { .. } | ErrorKind::NoModels { .. }) => {
                Action::Pop
            }
            (KeyId::OpenInit, ErrorKind::NoWorkspace { .. }) => {
                Action::Replace(super::first_step(Draft::new(CommandId::Init), ctx))
            }
            (KeyId::Retry, ErrorKind::NoDeepsec { .. }) => {
                if program_exists(&ctx.program, ctx.path_env.as_deref()) {
                    Action::Batch(vec![Action::Pop, Action::ok("deepsec found.")])
                } else {
                    self.kind = Self::deepsec_kind(ctx);
                    Action::err("deepsec is still not in an absolute folder on your PATH.")
                }
            }
            (KeyId::Retry, ErrorKind::Pi { .. } | ErrorKind::NoModels { .. }) if !self.checking => {
                self.checking = true;
                let dir = ctx.agent_dir.clone();
                let baseline = ctx.baseline.clone();
                Action::Batch(vec![
                    Action::note("Checking the Pi config again…"),
                    Action::spawn(move |r| {
                        let res = config::load(&dir, &baseline);
                        r.send(PiReloaded(PiState::from_load(&dir, res)));
                    }),
                ])
            }
            _ => Action::None,
        }
    }
}

impl Screen for ErrorScreen {
    fn title(&self) -> String {
        if self.from_command {
            "Error".into()
        } else {
            "Start".into()
        }
    }

    /// A start error never reached Home: the header names the error
    /// itself (screen review #6).
    fn heading(&self) -> String {
        self.crumbs().concat()
    }

    /// A start error never reached Home: its crumb is its own title alone
    /// (screen review #6); the app shows no crumb below it.
    fn crumbs(&self) -> Vec<String> {
        if self.from_command {
            vec![self.title()]
        } else {
            vec![self.texts().0.to_string()]
        }
    }

    fn keys(&self) -> Vec<KeyId> {
        let mut k = self.keys_base();
        if self.max_scroll > 0 {
            k.insert(0, KeyId::ScrollV);
        }
        k
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        if key == KeyId::ScrollV {
            self.scroll = match crate::app::keys::nav(ev) {
                Some(crate::app::keys::Nav::Up) => self.scroll.saturating_sub(1),
                Some(crate::app::keys::Nav::Down) => (self.scroll + 1).min(self.max_scroll),
                Some(crate::app::keys::Nav::First) => 0,
                Some(crate::app::keys::Nav::Last) => self.max_scroll,
                _ => self.scroll,
            };
            return Action::None;
        }
        self.on_key_base(key, ctx)
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let (title, cause, fixes) = self.texts();
        self.max_scroll = {
            let a = ctx.theme.ascii;
            let fixes: Vec<CleanText> = fixes.iter().map(|x| clean_line(x, a)).collect();
            draw_error_scrolled(
                f,
                area,
                &ctx.theme,
                &title.into(),
                &clean(&cause, a),
                &fixes,
                self.scroll,
            )
        };
        self.scroll = self.scroll.min(self.max_scroll);
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let Ok(r) = msg.downcast::<PiReloaded>() else {
            return Action::None;
        };
        self.checking = false;
        let state = r.0;
        if matches!(state, PiState::Loaded(_)) {
            return Action::Batch(vec![
                Action::SetPi(state),
                Action::Pop,
                Action::ok("Pi config loaded."),
            ]);
        }
        let mut probe = Ctx::for_tests();
        probe.pi = state.clone();
        probe.agent_dir = ctx.agent_dir.clone();
        let again = ErrorScreen::pi(&probe, self.from_command);
        self.kind = again.kind;
        Action::Batch(vec![
            Action::SetPi(state),
            Action::err("Still no usable Pi config."),
        ])
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        Line::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // DESIGN.md §8.10 (screen review #5): a Pi config with no enabled models gets its own copy,
    // which names the folder and enabledModels, not the generic 'cannot be used' text.
    #[test]
    fn no_models_names_the_folder_and_enabled_models() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::write(dir.join("models.json"), r#"{"providers":{}}"#).unwrap();
        let r = config::load(&dir, &config::Baseline::None);
        assert!(
            matches!(r, Err(config::LoadError::NoModels { .. })),
            "{r:?}"
        );
        let mut ctx = Ctx::for_tests();
        ctx.agent_dir = dir.clone();
        ctx.pi = PiState::from_load(&dir, r);
        let (title, cause, fixes) = ErrorScreen::pi(&ctx, false).texts();
        assert_eq!(title, "No models in your Pi config");
        assert!(cause.contains(&tilde(&dir)), "{cause}");
        assert!(fixes[0].contains("enabledModels"), "{fixes:?}");
        assert!(fixes[1].contains("enter continues"), "{fixes:?}");
    }

    // Launch-safety seam (audit finding 1): when deepsec is only reachable through a
    // relative PATH entry, the start error says so and names the fix, instead of
    // claiming deepsec is not installed.
    #[test]
    fn relative_path_entry_is_explained() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let exe = dir.join("deepsec");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.start_dir = dir;
        ctx.path_env = Some(".".into());
        let (title, cause, fixes) = ErrorScreen::no_deepsec(&ctx).texts();
        assert_ne!(title, "deepsec is not installed");
        assert!(cause.contains("the relative entry ."), "{cause}");
        assert!(
            fixes.iter().any(|f| f.contains("absolute path")),
            "{fixes:?}"
        );
        ctx.path_env = Some("/nonexistent-synthetic".into());
        assert_eq!(
            ErrorScreen::no_deepsec(&ctx).texts().0,
            "deepsec is not installed"
        );
    }

    fn rows(app: &mut crate::app::App, w: u16, h: u16) -> Vec<String> {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    // A start error never reached Home, so its crumb is
    // its own title alone; the enter hint says where it leads; esc from 'no workspace' lands on a
    // Home that says only init works there (screen review #6, DESIGN.md §4 and §8.10).
    #[test]
    fn start_errors_name_where_enter_leads_and_home_says_why() {
        use crate::app::App;
        use crate::app::screens::home::HomeScreen;
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut ctx = Ctx::for_tests();
        ctx.pi = PiState::Missing {
            agent_dir: PathBuf::from("/nope"),
        };
        ctx.size = (80, 24);
        let mut app = App::new(ctx, Box::new(HomeScreen::new()));
        let e = ErrorScreen::pi(&app.ctx, false);
        app.push(Box::new(e));
        let r = rows(&mut app, 80, 24);
        assert!(!r[0].contains("Home"), "{}", r[0]);
        assert!(r[0].contains("No Pi config found"), "{}", r[0]);
        assert!(r[23].contains("enter go to Home"), "{}", r[23]);

        let mut ctx = Ctx::for_tests();
        ctx.workspace = None;
        ctx.size = (80, 24);
        let mut app = App::new(ctx, Box::new(HomeScreen::new()));
        let e = ErrorScreen::no_workspace(&app.ctx, true);
        app.push(Box::new(e));
        let r = rows(&mut app, 80, 24);
        assert!(r[0].contains("No deepsec workspace here"), "{}", r[0]);
        assert!(r[23].contains("enter open init"), "{}", r[23]);
        let fixes = ErrorScreen::no_workspace(&app.ctx, true).texts().2;
        assert!(fixes[1].contains("enter opens init"), "{fixes:?}");
        app.handle_key(crossterm::event::KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::NONE,
        ));
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home"]);
        // Home's top block says what to do first (DESIGN.md §8.1): here deepsec
        // itself is missing, which the advice names before the workspace.
        let home = rows(&mut app, 80, 24).join("\n");
        assert!(home.contains("Next: deepsec is not installed"), "{home}");
    }
}
