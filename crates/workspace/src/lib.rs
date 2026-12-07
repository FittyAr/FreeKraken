//! Vista raíz de FreeKraken (Fase 0).
//!
//! Estructura de la ventana (docs/UI.md §1): barra de pestañas, barra de
//! herramientas, panel izquierdo | área central | panel derecho, Activity Log
//! opcional y barra de estado.

extern crate gpui_kit as gpui;

mod about;
pub mod actions;
mod ai;
mod ai_review;
mod bulk;
mod detail;
mod extra_actions;
mod git_actions;
mod home;
mod hosting;
mod launchpad;
mod onboarding;
mod palette;
mod preferences;
mod profiles;
mod pulls;
mod rebase;
mod ref_menu;
mod repo_tools;
mod sequence;
mod services;
mod sidebar;
mod tabs;
mod tools;
mod tree;
mod tutorial;
mod view;
mod wip;

pub use actions::{CONTEXT, init};
#[doc(hidden)]
pub use ai_review::{AiTestAction, CommitPlanReview, ResolutionReview};
pub use bulk::{BulkAction, BulkSummary};
pub use palette::PaletteMode;
pub use profiles::{ProfileHost, ProfileLoader, Profiles, WorkspaceEvent};
pub use sequence::SequenceStep;
pub use services::{AskpassRequests, Services, UpdateRunner, UpdateSupport};
pub use tutorial::{TutorialProbe, TutorialStep, TutorialTarget};
pub use view::Workspace;
