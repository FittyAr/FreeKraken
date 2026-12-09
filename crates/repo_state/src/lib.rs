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
mod tasks;
mod watch;

pub use filter::{RefFilter, RefKey};
pub use freekraken_git::{InProgress, InProgressKind};
pub use freekraken_git_cli::{
    CommitOptions, CommitPreview, ConflictSide, ConflictVersions, FinishOptions, FlowKind,
    GitflowConfig, LfsFilters, LfsLock, LocalChanges, MergeMode, Progress, PullMode, PushOptions,
    RebaseAction, RebaseStep, ResetMode, Sequence, SignatureStatus, SubmoduleConfig,
    SubmoduleState, SubmoduleStatus, TaskMerge, renamed_worktree_path, reorder_steps, squash_steps,
};
pub use freekraken_git_gix::superproject;
pub use ops::{JournalEntry, OpOutcome, OpRecord, Operation, RunningOp, TaskWorktree, sequence_of};
pub use repository::{
    CompareState, Comparison, DetailState, LoadState, MIN_COMMIT_LIMIT, RepoEvent, Repository,
};
pub use snapshot::{
    GraphItem, NodeId, RepoSnapshot, SnapshotOptions, WorktreeWip, build_exact_snapshot,
    build_snapshot,
};
pub use tasks::{WorktreeCard, load_card, suggest_task_names};
pub use watch::{Change, RepoWatcher, classify};

#[cfg(test)]
mod tests;
