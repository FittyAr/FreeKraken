//! Operaciones de escritura sobre un repo y su ejecución en segundo plano.
//!
//! Las mutaciones de un repo se serializan en una cola: nunca corren dos a
//! la vez. Las que mueven refs se apuntan en el diario para poder deshacerlas.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Result};
use freekraken_git_cli::{
    CmdOutput, CommitOptions, GitCli, LocalChanges, Progress, PullMode, PushOptions, RefState,
};
use freekraken_i18n::{t, t_with};

/// Una operación que cambia el repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    Stage(Vec<PathBuf>),
    Unstage(Vec<PathBuf>),
    StageAll,
    UnstageAll,
    /// Parche al índice (`cached`) o al árbol de trabajo.
    ApplyPatch {
        patch: String,
        cached: bool,
        reverse: bool,
    },
    Discard {
        tracked: Vec<PathBuf>,
        untracked: Vec<PathBuf>,
    },
    /// Añade un patrón al `.gitignore` y deja de seguir `untrack`.
    Ignore {
        pattern: String,
        untrack: Vec<PathBuf>,
    },
    Commit(CommitOptions),
    CreateBranch {
        name: String,
        start: String,
        checkout: bool,
    },
    Checkout {
        target: String,
        detach: bool,
        changes: LocalChanges,
    },
    /// Crea una rama local que sigue a la remota y cambia a ella.
    CheckoutRemote {
        remote_branch: String,
        changes: LocalChanges,
    },
    RenameBranch {
        old: String,
        new: String,
    },
    DeleteBranch {
        name: String,
        force: bool,
    },
    DeleteRemoteBranch {
        remote: String,
        name: String,
    },
    SetUpstream {
        branch: String,
        upstream: Option<String>,
    },
    CreateTag {
        name: String,
        target: String,
        message: Option<String>,
    },
    DeleteTag(String),
    PushTag {
        remote: String,
        name: String,
        delete: bool,
    },
    StashPush {
        message: Option<String>,
        include_untracked: bool,
        paths: Vec<PathBuf>,
    },
    StashApply(usize),
    StashPop(usize),
    StashDrop(usize),
    StashRename {
        index: usize,
        message: String,
    },
    Fetch {
        remote: Option<String>,
    },
    Pull(PullMode),
    Push(PushOptions),
}

impl Operation {
    /// Texto para la barra de estado y el Activity Log.
    pub fn label(&self) -> String {
        let one = |key: &str, name: &str| t_with(key, &[("name", name)]);
        match self {
            Operation::Stage(paths) => count_label("ops.stage", paths.len()),
            Operation::Unstage(paths) => count_label("ops.unstage", paths.len()),
            Operation::StageAll => t("ops.stage_all"),
            Operation::UnstageAll => t("ops.unstage_all"),
            Operation::ApplyPatch {
                cached: true,
                reverse: false,
                ..
            } => t("ops.stage_part"),
            Operation::ApplyPatch {
                cached: true,
                reverse: true,
                ..
            } => t("ops.unstage_part"),
            Operation::ApplyPatch { cached: false, .. } => t("ops.discard_part"),
            Operation::Discard { tracked, untracked } => {
                count_label("ops.discard", tracked.len() + untracked.len())
            }
            Operation::Ignore { pattern, .. } => one("ops.ignore", pattern),
            Operation::Commit(options) if options.amend => t("ops.amend"),
            Operation::Commit(_) => t("ops.commit"),
            Operation::CreateBranch { name, .. } => one("ops.create_branch", name),
            Operation::Checkout { target, .. } => one("ops.checkout", target),
            Operation::CheckoutRemote { remote_branch, .. } => one("ops.checkout", remote_branch),
            Operation::RenameBranch { old, new } => {
                t_with("ops.rename_branch", &[("old", old), ("new", new)])
            }
            Operation::DeleteBranch { name, .. } => one("ops.delete_branch", name),
            Operation::DeleteRemoteBranch { remote, name } => {
                one("ops.delete_remote_branch", &format!("{remote}/{name}"))
            }
            Operation::SetUpstream { branch, .. } => one("ops.set_upstream", branch),
            Operation::CreateTag { name, .. } => one("ops.create_tag", name),
            Operation::DeleteTag(name) => one("ops.delete_tag", name),
            Operation::PushTag {
                name,
                delete: false,
                ..
            } => one("ops.push_tag", name),
            Operation::PushTag {
                name, delete: true, ..
            } => one("ops.delete_remote_tag", name),
            Operation::StashPush { .. } => t("ops.stash"),
            Operation::StashApply(_) => t("ops.stash_apply"),
            Operation::StashPop(_) => t("ops.stash_pop"),
            Operation::StashDrop(_) => t("ops.stash_drop"),
            Operation::StashRename { .. } => t("ops.stash_rename"),
            Operation::Fetch { .. } => t("ops.fetch"),
            Operation::Pull(_) => t("ops.pull"),
            Operation::Push(options) => one("ops.push", &options.branch),
        }
    }

    /// Nombre corto y sin datos del usuario para la auditoría.
    pub fn kind(&self) -> &'static str {
        match self {
            Operation::Stage(_) => "stage",
            Operation::Unstage(_) => "unstage",
            Operation::StageAll => "stage_all",
            Operation::UnstageAll => "unstage_all",
            Operation::ApplyPatch { .. } => "apply_patch",
            Operation::Discard { .. } => "discard",
            Operation::Ignore { .. } => "ignore",
            Operation::Commit(_) => "commit",
            Operation::CreateBranch { .. } => "create_branch",
            Operation::Checkout { .. } | Operation::CheckoutRemote { .. } => "checkout",
            Operation::RenameBranch { .. } => "rename_branch",
            Operation::DeleteBranch { .. } => "delete_branch",
            Operation::DeleteRemoteBranch { .. } => "delete_remote_branch",
            Operation::SetUpstream { .. } => "set_upstream",
            Operation::CreateTag { .. } => "create_tag",
            Operation::DeleteTag(_) => "delete_tag",
            Operation::PushTag { .. } => "push_tag",
            Operation::StashPush { .. } => "stash_push",
            Operation::StashApply(_) => "stash_apply",
            Operation::StashPop(_) => "stash_pop",
            Operation::StashDrop(_) => "stash_drop",
            Operation::StashRename { .. } => "stash_rename",
            Operation::Fetch { .. } => "fetch",
            Operation::Pull(_) => "pull",
            Operation::Push(_) => "push",
        }
    }

    /// Si mueve refs locales y debe ir al diario de deshacer.
    pub fn journaled(&self) -> bool {
        matches!(
            self,
            Operation::Commit(_)
                | Operation::CreateBranch { .. }
                | Operation::Checkout { .. }
                | Operation::CheckoutRemote { .. }
                | Operation::RenameBranch { .. }
                | Operation::DeleteBranch { .. }
                | Operation::CreateTag { .. }
                | Operation::DeleteTag(_)
        )
    }

    /// Usa la red (muestra progreso y se puede cancelar).
    pub fn is_network(&self) -> bool {
        matches!(
            self,
            Operation::Fetch { .. }
                | Operation::Pull(_)
                | Operation::Push(_)
                | Operation::DeleteRemoteBranch { .. }
                | Operation::PushTag { .. }
        )
    }

    /// Ejecuta la operación (bloqueante: llamar desde un hilo de fondo).
    pub fn execute(
        &self,
        git: &GitCli,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let done = |r: Result<()>| r.map(|()| CmdOutput::default());
        match self {
            Operation::Stage(paths) => git.stage(paths),
            Operation::Unstage(paths) => git.unstage(paths),
            Operation::StageAll => git.stage_all(),
            Operation::UnstageAll => git.unstage_all(),
            Operation::ApplyPatch {
                patch,
                cached,
                reverse,
            } => git.apply_patch(patch, *cached, *reverse),
            Operation::Discard { tracked, untracked } => done(git.discard(tracked, untracked)),
            Operation::Ignore { pattern, untrack } => git.ignore(pattern, untrack),
            Operation::Commit(options) => git.commit(options).map(|(_, out)| out),
            Operation::CreateBranch {
                name,
                start,
                checkout,
            } => git.create_branch(name, start, *checkout),
            Operation::Checkout {
                target,
                detach,
                changes,
            } => git.checkout(target, *detach, *changes),
            Operation::CheckoutRemote {
                remote_branch,
                changes,
            } => done(git.checkout_remote(remote_branch, *changes)),
            Operation::RenameBranch { old, new } => git.rename_branch(old, new),
            Operation::DeleteBranch { name, force } => git.delete_branch(name, *force),
            Operation::DeleteRemoteBranch { remote, name } => {
                git.delete_remote_branch(remote, name, cancel, on_progress)
            }
            Operation::SetUpstream { branch, upstream } => {
                git.set_upstream(branch, upstream.as_deref())
            }
            Operation::CreateTag {
                name,
                target,
                message,
            } => git.create_tag(name, target, message.as_deref()),
            Operation::DeleteTag(name) => git.delete_tag(name),
            Operation::PushTag {
                remote,
                name,
                delete,
            } => git.push_tag(remote, name, *delete, cancel, on_progress),
            Operation::StashPush {
                message,
                include_untracked,
                paths,
            } => git
                .stash_push(message.as_deref(), *include_untracked, paths)
                .and_then(|stashed| {
                    if stashed {
                        Ok(CmdOutput::default())
                    } else {
                        Err(GitError::Backend(t("ops.nothing_to_stash")))
                    }
                }),
            Operation::StashApply(index) => git.stash_apply(*index),
            Operation::StashPop(index) => git.stash_pop(*index),
            Operation::StashDrop(index) => git.stash_drop(*index),
            Operation::StashRename { index, message } => done(git.stash_rename(*index, message)),
            Operation::Fetch { remote } => git.fetch(remote.as_deref(), true, cancel, on_progress),
            Operation::Pull(mode) => git.pull(*mode, cancel, on_progress),
            Operation::Push(options) => git.push(options, cancel, on_progress),
        }
    }
}

fn count_label(key: &str, count: usize) -> String {
    t_with(key, &[("count", &count.to_string())])
}

/// Entrada del diario: refs antes y después de una operación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    pub label: String,
    pub before: RefState,
    pub after: RefState,
}

/// Resultado de la última operación terminada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpOutcome {
    pub label: String,
    /// La operación, salvo en deshacer y rehacer.
    pub op: Option<Operation>,
    /// Tipo de operación, sin datos (auditoría).
    pub kind: &'static str,
    /// Salida de git y de los hooks si fue bien; el mensaje de error si no.
    pub result: std::result::Result<String, String>,
}

/// Operación en curso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningOp {
    pub label: String,
    pub progress: Option<Progress>,
    /// Usa la red y se puede cancelar.
    pub network: bool,
}

/// Lo que se ejecuta en segundo plano.
pub(crate) enum Job {
    Run(Operation),
    /// Lleva las refs de `from` a `to` (deshacer o rehacer).
    Restore {
        label: String,
        from: RefState,
        to: RefState,
    },
}

impl Job {
    pub fn label(&self) -> String {
        match self {
            Job::Run(op) => op.label(),
            Job::Restore { label, .. } => label.clone(),
        }
    }

    pub fn is_network(&self) -> bool {
        matches!(self, Job::Run(op) if op.is_network())
    }
}

/// Ejecuta un trabajo y, si corresponde, saca las fotos para el diario.
pub(crate) fn run_job(
    job: &Job,
    git: &GitCli,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> (Result<CmdOutput>, Option<(RefState, RefState)>) {
    match job {
        Job::Run(op) => {
            let before = op.journaled().then(|| git.ref_state().ok()).flatten();
            let result = op.execute(git, cancel, on_progress);
            let snapshots = match (&result, before) {
                (Ok(_), Some(before)) => git
                    .ref_state()
                    .ok()
                    .filter(|after| !before.same_as(after))
                    .map(|after| (before, after)),
                _ => None,
            };
            (result, snapshots)
        }
        Job::Restore { from, to, .. } => (
            git.restore_refs(from, to).map(|()| CmdOutput::default()),
            None,
        ),
    }
}
