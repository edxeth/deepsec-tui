//! Every screen in its own file, plus the helpers that start a command's
//! flow (first_step, start_command) and the values screens hand back down
//! the stack (ProjectChosen, FlowBack).

pub mod error;
pub mod findings;
pub mod form;
pub mod guide;
pub mod hints;
pub mod home;
pub mod models;
pub mod presets;
pub mod projects;
pub mod recipes;
pub mod review;
pub mod run_view;
pub mod runs;
pub mod thinking;

use super::ctx::{Ctx, PiState};
use super::draft::Draft;
use super::screen::{Action, Screen};
use crate::deepsec::{CommandId, ModelUse};

/// Handed back to the screen below (Home) by the project picker with
/// Action::PopWith: the project the user picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectChosen(pub String);

/// Handed back down the flow when the user goes back (esc), so the screen
/// below keeps the settings made further on.
#[derive(Clone, Debug, PartialEq)]
pub struct FlowBack(pub Draft);

/// The first screen of a command's flow: Model for commands that use a Pi
/// model, else Settings.
pub fn first_step(draft: Draft, ctx: &Ctx) -> Box<dyn Screen> {
    if draft.command.spec().model == ModelUse::Pi {
        Box::new(models::ModelsScreen::new(draft, ctx))
    } else {
        Box::new(form::FormScreen::new(draft, ctx))
    }
}

/// Start the flow of a command from Home, or show the error screen that
/// names what is missing (a workspace, the Pi config).
pub fn start_command(command: CommandId, ctx: &Ctx) -> Action {
    let spec = command.spec();
    if spec.needs_workspace && ctx.workspace.is_none() && ctx.script.is_none() {
        return Action::Push(Box::new(error::ErrorScreen::no_workspace(ctx, false)));
    }
    if spec.model == ModelUse::Pi {
        match &ctx.pi {
            PiState::Loaded(_) => {}
            PiState::Missing { .. } | PiState::Failed { .. } | PiState::NoModels { .. } => {
                return Action::Push(Box::new(error::ErrorScreen::pi(ctx, true)));
            }
        }
    }
    Action::Push(first_step(Draft::new(command), ctx))
}
