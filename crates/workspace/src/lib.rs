//! Vista raíz de FreeKraken (Fase 0).
//!
//! Estructura de la ventana (docs/UI.md §1): barra de pestañas, barra de
//! herramientas, panel izquierdo | área central | panel derecho, Activity Log
//! opcional y barra de estado.

extern crate gpui_kit as gpui;

mod about;
pub mod actions;
mod activity;
mod add_remote;
mod agents;
mod ai;
mod ai_privacy;
mod ai_review;
mod all_files;
mod app_menu;
mod autocomplete;
mod background;
mod branch_compare;
mod branch_names;
mod branch_picker;
mod bulk;
mod co_authors;
mod commit_rules;
mod connection;
mod daily;
mod daily_menu;
mod detail;
mod dictionaries;
mod drafts;
mod drop;
mod error_dialogs;
mod extra_actions;
mod flow;
mod fork_mode;
mod git_actions;
mod git_env;
mod global_prefs;
mod home;
mod hosting;
mod inbox;
mod issue_links;
mod jj;
mod keymap;
mod launchpad;
mod left_sections;
mod lock_file;
mod modules_ui;
mod multi_select;
mod new_repo;
mod onboarding;
mod op_errors;
mod op_feedback;
mod palette;
mod plugin_images;
mod plugin_manager;
mod plugin_panel;
mod plugins;
mod preferences;
mod profiles;
mod pull_edit;
mod pull_extras;
mod pull_groups;
mod pull_stack;
mod pull_status;
mod pulls;
mod rebase;
mod ref_menu;
mod ref_selection;
mod repo_manager;
mod repo_settings;
mod repo_tools;
mod restart;
mod sequence;
mod services;
mod sidebar;
mod signing;
mod spelling;
mod ssh_keys;
mod sync;
mod tabs;
mod tools;
mod trackers;
mod tree;
mod tutorial;
mod view;
mod window_state;
mod wip;
mod worktrees_ui;

pub use actions::{CONTEXT, init};
pub use agents::{AgentStatus, NewTask};
#[doc(hidden)]
pub use ai_review::{AiTestAction, CommitPlanReview, PlanItem};
pub use branch_picker::BranchPurpose;
pub use bulk::{BulkAction, BulkSummary};
pub use flow::Prediction;
pub use jj::{InitJj, ToggleJjView};
pub use palette::PaletteMode;
pub use profiles::{ProfileHost, ProfileLoader, Profiles, WorkspaceEvent};
pub use sequence::SequenceStep;
pub use services::{
    AskpassRequests, MemoryNotifier, NoticeClicks, Notifier, RestartHook, Services, SystemNotice,
    UpdateEvents, UpdateRunner, UpdateSupport,
};
pub use tutorial::{TutorialProbe, TutorialStep, TutorialTarget};
pub use view::Workspace;
pub use window_state::initial_window_bounds;
pub use wip::ChangeKind;
