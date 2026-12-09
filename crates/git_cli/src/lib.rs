//! Mutaciones Git con el binario `git` (docs/PLAN.md §4.2).
//!
//! Las lecturas van por `git_gix`; todo lo que cambia el repo pasa por aquí
//! para respetar hooks, filtros, configuración y credenciales del usuario
//! exactamente como lo haría `git` en la terminal. Cada invocación corre sin
//! terminal ni editor y con las rutas literales.

mod advanced;
mod compose;
mod config;
mod daily;
pub mod environment;
mod extras;
mod flow;
mod identity;
mod journal;
mod modules;
mod moves;
mod multi;
mod new_repo;
mod ops;
mod progress;
mod protected;
mod pulls;
mod rejection;
mod remote_tags;
mod rescue;
mod runner;
mod signing;
mod ssh;
mod system_path;
mod tasks;
mod tools;
mod trace;
mod worktrees;
pub use freekraken_git::wsl;

pub use advanced::{
    CloneOptions, ConflictSide, ConflictVersions, MergeMode, RebaseAction, RebaseStep, Sequence,
    SignatureStatus, clone, init, rebase_todo,
};
pub use compose::{CommitGroup, GroupsError, HunkRef, StagedFile, check_groups};
pub use config::{
    ConfigScope, certificate_failure, pin_key, pinned_key_mismatch, pinned_session_config,
    server_of, verify_key,
};
pub use daily::{FastForwarded, stale_lock_file};
pub use extras::{
    HookFailure, RepoSummary, WhitespaceReport, dubious_ownership, local_changes_overwritten,
};
pub use flow::{FinishOptions, FlowKind, GitflowConfig, PendingFinish};
pub use identity::{AccountIdentity, remote_patterns};
pub use journal::{HeadRef, RefState};
pub use modules::{
    LfsFilters, LfsLock, SubmoduleConfig, SubmoduleState, SubmoduleStatus, lfs_filters_state,
    lfs_patterns_in, parse_lfs_locks, parse_submodule_status,
};
pub use multi::{CommitPreview, reorder_steps, squash_steps};
pub use new_repo::{IGNORE_TEMPLATES, IgnoreTemplate, LICENSES, License, RepoSetup};
pub use ops::{
    CommitOptions, LocalChanges, PullMode, PushOptions, ResetMode, auto_stash_message,
    git_not_found, trash_failed,
};
pub use progress::{OverallProgress, Progress, ProgressKind, ProgressParser};
pub use protected::is_protected;
pub use rejection::{
    BlockedSecret, PushProtection, push_denied, push_missing_scope, push_protection,
};
pub use remote_tags::parse_ls_remote_tags;
pub use rescue::{Rescue, SavedFile};
pub use runner::{CmdOutput, GitCli};
pub use signing::{
    SigningConfig, SigningFormat, SigningKey, SigningScope, default_allowed_signers,
    generate_gpg_key, secret_keys, trust_ssh_signer,
};
pub use ssh::{SshDefaults, WINDOWS_SSH};
pub use system_path::{refresh_system_path, set_git_program};
pub use tasks::{BASE_KEY, TASK_KEY, TaskMerge, parked_ignored_ref, parked_ref};
pub use tools::ExternalTool;
pub use trace::CommandTrace;
pub use worktrees::{parse_worktree_locks, renamed_worktree_path};

#[cfg(test)]
mod tests;
