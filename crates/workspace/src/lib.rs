//! Vista raíz de FreeKraken (Fase 0).
//!
//! Estructura de la ventana (docs/UI.md §1): barra de pestañas, barra de
//! herramientas, panel izquierdo | área central | panel derecho, Activity Log
//! opcional y barra de estado.

extern crate gpui_kit as gpui;

pub mod actions;
mod ai;
mod detail;
mod git_actions;
mod home;
mod hosting;
mod launchpad;
mod onboarding;
mod palette;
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
mod view;
mod wip;

pub use actions::{CONTEXT, init};
pub use palette::PaletteMode;
pub use sequence::SequenceStep;
pub use services::{AskpassRequests, Services};
pub use view::Workspace;
