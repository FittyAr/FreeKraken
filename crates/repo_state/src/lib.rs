//! Estado de los repos abiertos (docs/PLAN.md §4.3 y §4.4).
//!
//! Cada pestaña tiene un `Entity<Repository>` con un [`RepoSnapshot`]
//! inmutable. Las lecturas caras se hacen en hilos de fondo y las vistas
//! observan la entidad para volver a pintarse.

extern crate gpui_kit as gpui;

mod filter;
mod ops;
mod repository;
mod snapshot;
mod watch;

pub use filter::{RefFilter, RefKey};
pub use freekraken_git_cli::{CommitOptions, LocalChanges, Progress, PullMode, PushOptions};
pub use ops::{JournalEntry, OpOutcome, Operation, RunningOp};
pub use repository::{CompareState, Comparison, DetailState, LoadState, RepoEvent, Repository};
pub use snapshot::{GraphItem, NodeId, RepoSnapshot, SnapshotOptions, build_snapshot};
pub use watch::{Change, RepoWatcher, classify};

#[cfg(test)]
mod tests;
