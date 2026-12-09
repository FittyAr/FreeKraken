//! Operaciones de escritura sobre un repo y su ejecución en segundo plano.
//!
//! Las mutaciones de un repo se serializan en una cola: nunca corren dos a
//! la vez. Las que mueven refs se apuntan en el diario para poder deshacerlas.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Oid, Result};
use freekraken_git_cli::{
    CmdOutput, CommandTrace, CommitGroup, CommitOptions, ConflictSide, FinishOptions, FlowKind,
    GitCli, GitflowConfig, HeadRef, LfsFilters, LocalChanges, MergeMode, Progress, ProgressKind,
    PullMode, PushOptions, RebaseStep, RefState, Rescue, ResetMode, Sequence, TaskMerge,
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
        patch: Vec<u8>,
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
        /// Dejar de seguir todo lo que coincide con el patrón.
        untrack: bool,
    },
    Commit(CommitOptions),
    /// Reparte lo preparado en varios commits (uno por grupo, en orden).
    ComposeCommits {
        groups: Vec<CommitGroup>,
        options: CommitOptions,
    },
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
    Merge {
        target: String,
        mode: MergeMode,
    },
    /// Rebase de `branch` (o de la actual) sobre `onto`.
    Rebase {
        onto: String,
        branch: Option<String>,
    },
    /// Lleva los commits de la rama actual que siguen a `base` sobre `onto`
    /// y deja atrás los demás (`git rebase --onto`).
    RebaseFrom {
        onto: String,
        base: Oid,
    },
    /// Rebase interactivo desde `base` (del commit más antiguo al más nuevo).
    RebaseInteractive {
        base: String,
        steps: Vec<RebaseStep>,
    },
    /// Cambia de sitio `moved` commits arrastrándolos en el grafo (rebase
    /// interactivo desde `base`).
    ReorderCommits {
        base: String,
        steps: Vec<RebaseStep>,
        moved: usize,
    },
    CherryPick(Vec<Oid>),
    /// Cambia a `branch` y aplica `commits` encima (soltar commits sobre
    /// otra rama).
    CherryPickOnto {
        branch: String,
        commits: Vec<Oid>,
        changes: LocalChanges,
    },
    /// Avance rápido de la rama local `branch` hasta `to`.
    FastForward {
        branch: String,
        to: String,
    },
    /// Mueve una rama que no es la actual a `to` (`git branch -f`).
    MoveBranch {
        branch: String,
        to: String,
    },
    Revert {
        commit: Oid,
        mainline: Option<u32>,
    },
    Reset {
        target: Oid,
        mode: ResetMode,
    },
    Continue(Sequence),
    /// Termina el merge a medias con este mensaje.
    ContinueMerge {
        message: String,
    },
    /// Continúa un rebase detenido en un `edit`, juntando con ese commit
    /// todos los cambios del árbol de trabajo.
    ContinueEdit,
    Abort(Sequence),
    Skip(Sequence),
    /// Resuelve conflictos con un lado entero, o (`None`) los marca
    /// resueltos con su contenido actual.
    Resolve {
        paths: Vec<PathBuf>,
        side: Option<ConflictSide>,
    },
    /// Guarda el resultado de la herramienta de conflictos.
    WriteResolution {
        path: PathBuf,
        content: String,
    },
    RestoreFiles {
        commit: Oid,
        paths: Vec<PathBuf>,
    },
    ApplyPatchFile {
        file: PathBuf,
        /// Como commits (`git am`).
        am: bool,
    },
    AddWorktree {
        path: PathBuf,
        branch: String,
        new_branch: bool,
    },
    RemoveWorktree {
        path: PathBuf,
        force: bool,
    },
    /// Crea un worktree en el commit `start`, con una rama nueva o, sin
    /// ella, con HEAD desacoplado.
    AddWorktreeAt {
        path: PathBuf,
        branch: Option<String>,
        start: Oid,
    },
    /// Quita el worktree y luego borra su rama, solo si ya está fusionada
    /// (`git branch -d`): una rama con trabajo sin fusionar se queda.
    /// Con `remote` (remoto y nombre allí) también la borra del remoto; en
    /// ese caso sus commits tienen que estar además en otra rama.
    RemoveWorktreeAndBranch {
        path: PathBuf,
        branch: String,
        remote: Option<(String, String)>,
    },
    /// Mueve o renombra un worktree.
    MoveWorktree {
        from: PathBuf,
        to: PathBuf,
    },
    LockWorktree {
        path: PathBuf,
        reason: Option<String>,
    },
    UnlockWorktree(PathBuf),
    AddSubmodule {
        url: String,
        path: PathBuf,
        branch: Option<String>,
    },
    /// Cambia la URL y la rama de un submódulo en `.gitmodules`.
    EditSubmodule {
        name: String,
        path: PathBuf,
        url: String,
        branch: Option<String>,
    },
    RemoveSubmodule(PathBuf),
    /// Actualizar los submódulos solos (`submodule.recurse`) o dejar de
    /// hacerlo.
    FollowSubmodules(bool),
    UpdateSubmodules,
    LfsPull,
    /// Borra copias locales de archivos LFS antiguos.
    LfsPrune,
    /// Escribe o actualiza los filtros globales de LFS según su estado.
    LfsInstall(LfsFilters),
    /// `git maintenance run`.
    Maintenance,
    /// Programa (`true`) o quita (`false`) el mantenimiento en segundo
    /// plano del repo.
    ScheduleMaintenance(bool),
    /// `git commit-graph write --reachable` (acelera el grafo).
    WriteCommitGraph,
    /// `git gc`.
    Gc,
    AddRemote {
        name: String,
        url: String,
    },
    /// El fork pasa a ser `origin` y el original, `upstream`.
    UseFork {
        url: String,
    },
    /// Borra las ramas fusionadas cuyo upstream desapareció del remoto.
    PruneGoneBranches {
        /// Ramas que no se tocan, con `*` para cualquier texto.
        keep: Vec<String>,
    },
    /// Trae una ref concreta (la rama de un pull request).
    FetchRefspec {
        remote: String,
        refspec: String,
    },
    /// Sparse checkout en modo cone con estos directorios; `None` lo quita.
    SparseCheckout(Option<Vec<String>>),
    /// Vuelve a aplicar las carpetas del sparse checkout.
    SparseReapply,
    /// Completa la historia de un clon superficial.
    Unshallow,
    GitflowInit(GitflowConfig),
    GitflowStart {
        kind: FlowKind,
        name: String,
    },
    GitflowFinish {
        kind: FlowKind,
        name: String,
        options: FinishOptions,
    },
    /// Avanza las ramas que siguen a un upstream por delante (BR-08); la
    /// actual solo con `include_current`.
    FastForwardTracking {
        include_current: bool,
    },
    RemoveRemote(String),
    RenameRemote {
        old: String,
        new: String,
    },
    SetRemoteUrl {
        name: String,
        url: String,
    },
    /// Stash solo de lo preparado (STASH-02).
    StashStaged {
        message: Option<String>,
    },
    /// Aplica archivos sueltos de un stash (STASH-02).
    StashApplyPaths {
        index: usize,
        paths: Vec<PathBuf>,
    },
    /// Anota un tag existente o cambia su mensaje (TAG-01).
    AnnotateTag {
        name: String,
        message: String,
    },
    /// Worktree nuevo para una tarea: la rama `branch` desde `base` en `path`.
    CreateTask {
        path: PathBuf,
        branch: String,
        base: String,
        task: String,
    },
    /// Lleva la rama de una tarea a su base.
    MergeTask {
        branch: String,
        base: String,
        mode: TaskMerge,
        message: String,
    },
    /// Quita el worktree de una tarea y su rama; deshacer los recupera, con
    /// los cambios que no se habían commiteado.
    DiscardTask {
        path: PathBuf,
        branch: String,
        base: Option<String>,
        task: Option<String>,
        /// Guardar también los archivos ignorados (salidas de compilación),
        /// que deshacer devuelve a la carpeta.
        keep_ignored: bool,
    },
    /// Guarda en un stash solo las líneas de `patch` y las quita del
    /// árbol de trabajo (STASH-02).
    StashPatch {
        patch: Vec<u8>,
        message: Option<String>,
    },
    /// Cambia el mensaje del último commit sin tocar su contenido
    /// (COMMIT-07).
    RewordHead {
        message: String,
    },
    /// Cambia claves de la configuración local del repo; `None` la borra
    /// (REPO-13, HOOK-03).
    SetLocalConfig {
        entries: Vec<(String, Option<String>)>,
    },
    /// Repite una operación guardando antes los cambios locales en un stash
    /// que se vuelve a aplicar al terminar (BR-03).
    Autostash(Box<Operation>),
    /// Revierte varios commits (del más nuevo al más antiguo).
    RevertCommits(Vec<Oid>),
    /// Crea la rama `name` en `start`, cambia a ella y aplica `commits`.
    CherryPickToNewBranch {
        name: String,
        start: String,
        commits: Vec<Oid>,
        changes: LocalChanges,
    },
    /// Une varios commits en uno (rebase interactivo desde `base`).
    SquashCommits {
        base: String,
        steps: Vec<RebaseStep>,
    },
    /// Inicializa o lleva un submódulo al commit registrado.
    UpdateSubmodule(PathBuf),
    /// Sigue un patrón con LFS (`.gitattributes`).
    LfsTrack(String),
    LfsUntrack(String),
    LfsLock(PathBuf),
    LfsUnlock {
        path: PathBuf,
        force: bool,
    },
    /// Commit de solo estos archivos, tal como están en el árbol de
    /// trabajo; lo demás preparado sigue preparado (sugerencias de un PR).
    CommitPaths {
        paths: Vec<PathBuf>,
        options: CommitOptions,
    },
    /// Rebase de una pila de ramas (PR-07): la cima `top` sobre `onto`,
    /// moviendo las intermedias, luego cada otra cima de `above` (con la
    /// rama de la que sale) si la pila se abre, y push forzado (con lease)
    /// de `push` a `remote` si termina sin conflictos. Las ramas de `push`
    /// que falten en local se crean desde `remote`.
    RebaseStack {
        onto: String,
        top: String,
        above: Vec<(String, String)>,
        remote: String,
        push: Vec<String>,
    },
}

/// Worktree de una tarea que deshacer y rehacer quitan o vuelven a crear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub base: Option<String>,
    pub task: Option<String>,
    /// La operación lo creó (deshacer lo quita); si no, lo quitó (deshacer
    /// lo vuelve a crear).
    pub created: bool,
    /// Al quitarlo se guardan también sus archivos ignorados.
    pub keep_ignored: bool,
}

impl Operation {
    /// Texto para la barra de estado y el Activity Log.
    #[allow(clippy::too_many_lines, reason = "un brazo por operación")]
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
            Operation::ComposeCommits { groups, .. } => count_label("ops.compose", groups.len()),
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
            Operation::Merge {
                target,
                mode: MergeMode::Squash,
            } => one("ops.squash", target),
            Operation::Merge { target, .. } => one("ops.merge", target),
            Operation::Rebase { onto, .. } | Operation::RebaseFrom { onto, .. } => {
                one("ops.rebase", onto)
            }
            Operation::RebaseInteractive { .. } => t("ops.rebase_interactive"),
            Operation::ReorderCommits { moved, .. } => count_label("ops.reorder_commits", *moved),
            Operation::CherryPick(commits) => count_label("ops.cherry_pick", commits.len()),
            Operation::CherryPickOnto {
                branch, commits, ..
            } => freekraken_i18n::t_count(
                "ops.cherry_pick_onto",
                commits.len(),
                &[("branch", branch)],
            ),
            Operation::FastForward { branch, to } => {
                t_with("ops.fast_forward_to", &[("branch", branch), ("to", to)])
            }
            Operation::MoveBranch { branch, to } => {
                t_with("ops.move_branch", &[("branch", branch), ("to", to)])
            }
            Operation::Revert { commit, .. } => one("ops.revert", &commit.short(7)),
            Operation::Reset { target, mode } => {
                let key = match mode {
                    ResetMode::Soft => "ops.reset_soft",
                    ResetMode::Mixed => "ops.reset_mixed",
                    ResetMode::Hard => "ops.reset_hard",
                };
                one(key, &target.short(7))
            }
            Operation::Continue(_) | Operation::ContinueEdit | Operation::ContinueMerge { .. } => {
                t("ops.continue")
            }
            Operation::Abort(_) => t("ops.abort"),
            Operation::Skip(_) => t("ops.skip"),
            Operation::Resolve { paths, .. } => count_label("ops.resolve", paths.len()),
            Operation::WriteResolution { .. } => count_label("ops.resolve", 1),
            Operation::RestoreFiles { paths, .. } => match paths.as_slice() {
                [path] => one("ops.restore_file", &path.display().to_string()),
                _ => count_label("ops.restore_files", paths.len()),
            },
            Operation::ApplyPatchFile { .. } => t("ops.apply_patch_file"),
            Operation::AddWorktree { branch, .. } => one("ops.add_worktree", branch),
            Operation::RemoveWorktree { .. } => t("ops.remove_worktree"),
            Operation::AddWorktreeAt { start, .. } => one("ops.add_worktree_at", &start.short(7)),
            Operation::RemoveWorktreeAndBranch { branch, .. } => {
                one("ops.remove_worktree_branch", branch)
            }
            Operation::MoveWorktree { to, .. } => {
                one("ops.move_worktree", &to.display().to_string())
            }
            Operation::LockWorktree { path, .. } => {
                one("ops.lock_worktree", &path.display().to_string())
            }
            Operation::UnlockWorktree(path) => {
                one("ops.unlock_worktree", &path.display().to_string())
            }
            Operation::AddSubmodule { path, .. } => {
                one("ops.add_submodule", &path.display().to_string())
            }
            Operation::EditSubmodule { path, .. } => {
                one("ops.edit_submodule", &path.display().to_string())
            }
            Operation::RemoveSubmodule(path) => {
                one("ops.remove_submodule", &path.display().to_string())
            }
            Operation::FollowSubmodules(true) => t("ops.follow_submodules"),
            Operation::FollowSubmodules(false) => t("ops.unfollow_submodules"),
            Operation::UpdateSubmodules => t("ops.update_submodules"),
            Operation::LfsPull => t("ops.lfs_pull"),
            Operation::LfsPrune => t("ops.lfs_prune"),
            Operation::LfsInstall(_) => t("ops.lfs_install"),
            Operation::Maintenance => t("ops.maintenance"),
            Operation::ScheduleMaintenance(true) => t("ops.schedule_maintenance"),
            Operation::ScheduleMaintenance(false) => t("ops.unschedule_maintenance"),
            Operation::WriteCommitGraph => t("ops.write_commit_graph"),
            Operation::Gc => t("ops.gc"),
            Operation::AddRemote { name, .. } => one("ops.add_remote", name),
            Operation::UseFork { .. } => t("ops.use_fork"),
            Operation::PruneGoneBranches { .. } => t("ops.prune_gone"),
            Operation::FetchRefspec { remote, .. } => one("ops.fetch_ref", remote),
            Operation::SparseCheckout(Some(_)) => t("ops.sparse"),
            Operation::SparseCheckout(None) => t("ops.sparse_off"),
            Operation::SparseReapply => t("ops.sparse_reapply"),
            Operation::Unshallow => t("ops.unshallow"),
            Operation::GitflowInit(_) => t("ops.gitflow_init"),
            Operation::GitflowStart { name, .. } => one("ops.gitflow_start", name),
            Operation::GitflowFinish { name, .. } => one("ops.gitflow_finish", name),
            Operation::FastForwardTracking { .. } => t("ops.fast_forward_tracking"),
            Operation::RemoveRemote(name) => one("ops.remove_remote", name),
            Operation::RenameRemote { old, new } => {
                t_with("ops.rename_remote", &[("old", old), ("new", new)])
            }
            Operation::SetRemoteUrl { name, .. } => one("ops.set_remote_url", name),
            Operation::StashStaged { .. } => t("ops.stash_staged"),
            Operation::StashApplyPaths { paths, .. } => {
                count_label("ops.stash_apply_paths", paths.len())
            }
            Operation::AnnotateTag { name, .. } => one("ops.annotate_tag", name),
            Operation::CreateTask { task, .. } => one("ops.create_task", task),
            Operation::MergeTask {
                branch, base, mode, ..
            } => {
                let key = match mode {
                    TaskMerge::Merge => "ops.merge_task",
                    TaskMerge::Squash => "ops.squash_task",
                    TaskMerge::Rebase => "ops.rebase_task",
                };
                t_with(key, &[("name", branch), ("base", base)])
            }
            Operation::DiscardTask { branch, .. } => one("ops.discard_task", branch),
            Operation::StashPatch { .. } => t("ops.stash_patch"),
            Operation::RewordHead { .. } => t("ops.reword_head"),
            Operation::SetLocalConfig { .. } => t("ops.set_local_config"),
            Operation::Autostash(op) => op.label(),
            Operation::RevertCommits(commits) => count_label("ops.revert_many", commits.len()),
            Operation::CherryPickToNewBranch { name, commits, .. } => freekraken_i18n::t_count(
                "ops.cherry_pick_new_branch",
                commits.len(),
                &[("branch", name)],
            ),
            Operation::SquashCommits { steps, .. } => count_label(
                "ops.squash_commits",
                steps
                    .iter()
                    .filter(|s| s.action != freekraken_git_cli::RebaseAction::Pick)
                    .count(),
            ),
            Operation::UpdateSubmodule(path) => {
                one("ops.update_submodule", &path.display().to_string())
            }
            Operation::LfsTrack(pattern) => one("ops.lfs_track", pattern),
            Operation::LfsUntrack(pattern) => one("ops.lfs_untrack", pattern),
            Operation::LfsLock(path) => one("ops.lfs_lock", &path.display().to_string()),
            Operation::LfsUnlock { path, .. } => one("ops.lfs_unlock", &path.display().to_string()),
            Operation::CommitPaths { paths, .. } => count_label("ops.commit_paths", paths.len()),
            Operation::RebaseStack { onto, top, .. } => {
                t_with("ops.rebase_stack", &[("top", top), ("onto", onto)])
            }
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
            Operation::ComposeCommits { .. } => "compose_commits",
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
            Operation::Merge { .. } => "merge",
            Operation::Rebase { .. } | Operation::RebaseFrom { .. } => "rebase",
            Operation::RebaseInteractive { .. } => "rebase_interactive",
            Operation::ReorderCommits { .. } => "reorder_commits",
            Operation::CherryPick(_)
            | Operation::CherryPickOnto { .. }
            | Operation::CherryPickToNewBranch { .. } => "cherry_pick",
            Operation::FastForward { .. } => "fast_forward",
            Operation::MoveBranch { .. } => "move_branch",
            Operation::Revert { .. } | Operation::RevertCommits(_) => "revert",
            Operation::Reset { .. } => "reset",
            Operation::Continue(_) => "continue",
            Operation::ContinueEdit => "continue_edit",
            Operation::ContinueMerge { .. } => "continue_merge",
            Operation::Abort(_) => "abort",
            Operation::Skip(_) => "skip",
            Operation::Resolve { .. } | Operation::WriteResolution { .. } => "resolve",
            Operation::RestoreFiles { .. } => "restore_file",
            Operation::ApplyPatchFile { .. } => "apply_patch_file",
            Operation::AddWorktree { .. } | Operation::AddWorktreeAt { .. } => "add_worktree",
            Operation::RemoveWorktree { .. } | Operation::RemoveWorktreeAndBranch { .. } => {
                "remove_worktree"
            }
            Operation::UpdateSubmodules | Operation::UpdateSubmodule(_) => "update_submodules",
            Operation::LfsPull => "lfs_pull",
            Operation::MoveWorktree { .. } => "move_worktree",
            Operation::LockWorktree { .. } => "lock_worktree",
            Operation::UnlockWorktree(_) => "unlock_worktree",
            Operation::AddSubmodule { .. } => "add_submodule",
            Operation::EditSubmodule { .. } => "edit_submodule",
            Operation::RemoveSubmodule(_) => "remove_submodule",
            Operation::FollowSubmodules(_) => "follow_submodules",
            Operation::LfsPrune => "lfs_prune",
            Operation::LfsInstall(_) => "lfs_install",
            Operation::Maintenance => "maintenance",
            Operation::ScheduleMaintenance(_) => "schedule_maintenance",
            Operation::WriteCommitGraph => "write_commit_graph",
            Operation::Gc => "gc",
            Operation::AddRemote { .. } => "add_remote",
            Operation::UseFork { .. } => "use_fork",
            Operation::PruneGoneBranches { .. } => "prune_gone",
            Operation::FetchRefspec { .. } => "fetch_ref",
            Operation::SparseCheckout(_) | Operation::SparseReapply => "sparse_checkout",
            Operation::Unshallow => "unshallow",
            Operation::GitflowInit(_) => "gitflow_init",
            Operation::GitflowStart { .. } => "gitflow_start",
            Operation::GitflowFinish { .. } => "gitflow_finish",
            Operation::FastForwardTracking { .. } => "fast_forward_tracking",
            Operation::RemoveRemote(_) => "remove_remote",
            Operation::RenameRemote { .. } => "rename_remote",
            Operation::SetRemoteUrl { .. } => "set_remote_url",
            Operation::StashStaged { .. } => "stash_staged",
            Operation::StashApplyPaths { .. } => "stash_apply_paths",
            Operation::AnnotateTag { .. } => "annotate_tag",
            Operation::CreateTask { .. } => "create_task",
            Operation::MergeTask { .. } => "merge_task",
            Operation::DiscardTask { .. } => "discard_task",
            Operation::StashPatch { .. } => "stash_patch",
            Operation::RewordHead { .. } => "reword_head",
            Operation::SetLocalConfig { .. } => "set_local_config",
            Operation::Autostash(op) => op.kind(),
            Operation::SquashCommits { .. } => "squash_commits",
            Operation::LfsTrack(_) => "lfs_track",
            Operation::LfsUntrack(_) => "lfs_untrack",
            Operation::LfsLock(_) => "lfs_lock",
            Operation::LfsUnlock { .. } => "lfs_unlock",
            Operation::CommitPaths { .. } => "commit_paths",
            Operation::RebaseStack { .. } => "rebase_stack",
        }
    }

    /// Si mueve refs locales y debe ir al diario de deshacer.
    pub fn journaled(&self) -> bool {
        if let Operation::Autostash(op) = self {
            return op.journaled();
        }
        matches!(
            self,
            Operation::Commit(_)
                | Operation::ComposeCommits { .. }
                | Operation::CreateBranch { .. }
                | Operation::Checkout { .. }
                | Operation::CheckoutRemote { .. }
                | Operation::RenameBranch { .. }
                | Operation::DeleteBranch { .. }
                | Operation::CreateTag { .. }
                | Operation::DeleteTag(_)
                | Operation::Merge { .. }
                | Operation::Rebase { .. }
                | Operation::RebaseFrom { .. }
                | Operation::RebaseInteractive { .. }
                | Operation::ReorderCommits { .. }
                | Operation::CherryPick(_)
                | Operation::CherryPickOnto { .. }
                | Operation::FastForward { .. }
                | Operation::MoveBranch { .. }
                | Operation::Revert { .. }
                | Operation::Reset { .. }
                | Operation::Continue(Sequence::Merge | Sequence::CherryPick | Sequence::Revert)
                | Operation::ContinueMerge { .. }
                | Operation::GitflowInit(_)
                | Operation::GitflowStart { .. }
                | Operation::GitflowFinish { .. }
                | Operation::FastForwardTracking { .. }
                | Operation::AnnotateTag { .. }
                | Operation::CreateTask { .. }
                | Operation::MergeTask { .. }
                | Operation::DiscardTask { .. }
                | Operation::RewordHead { .. }
                | Operation::RevertCommits(_)
                | Operation::CherryPickToNewBranch { .. }
                | Operation::SquashCommits { .. }
                | Operation::CommitPaths { .. }
                | Operation::RebaseStack { .. }
        )
    }

    /// No mueve refs locales, pero se guarda lo que borra para poder
    /// deshacerla (descartar, borrar un stash, quitar un remoto…).
    pub fn rescuable(&self) -> bool {
        matches!(
            self,
            Operation::Discard { .. }
                | Operation::ApplyPatch {
                    cached: false,
                    reverse: true,
                    ..
                }
                | Operation::StashDrop(_)
                | Operation::RemoveRemote(_)
                | Operation::DeleteRemoteBranch { .. }
        )
    }

    /// Si se puede deshacer al terminar.
    pub fn undoable(&self) -> bool {
        self.journaled() || self.rescuable()
    }

    /// Guarda lo que la operación va a borrar. Si no se puede, se hace
    /// igual, sin deshacer.
    fn rescue(&self, git: &GitCli) -> Option<Rescue> {
        let saved = match self {
            Operation::Discard { tracked, untracked } => git.rescue_discard(tracked, untracked),
            Operation::ApplyPatch {
                patch,
                cached: false,
                reverse: true,
            } => Ok(Some(Rescue::Patch(patch.clone()))),
            Operation::StashDrop(index) => git.rescue_stash(*index),
            Operation::RemoveRemote(name) => git.rescue_remote(name).map(Some),
            Operation::DeleteRemoteBranch { remote, name } => {
                Ok(git.rescue_remote_branch(remote, name))
            }
            _ => Ok(None),
        };
        saved.unwrap_or_else(|err| {
            tracing::warn!(%err, kind = self.kind(), "no se podrá deshacer");
            None
        })
    }

    /// Worktree de tarea que crea o quita, para deshacerlo.
    pub fn task_worktree(&self) -> Option<TaskWorktree> {
        match self {
            Operation::CreateTask {
                path,
                branch,
                base,
                task,
            } => Some(TaskWorktree {
                path: path.clone(),
                branch: branch.clone(),
                base: Some(base.clone()),
                task: Some(task.clone()),
                created: true,
                keep_ignored: false,
            }),
            Operation::DiscardTask {
                path,
                branch,
                base,
                task,
                keep_ignored,
            } => Some(TaskWorktree {
                path: path.clone(),
                branch: branch.clone(),
                base: base.clone(),
                task: task.clone(),
                created: false,
                keep_ignored: *keep_ignored,
            }),
            _ => None,
        }
    }

    /// Usa la red (muestra progreso y se puede cancelar).
    pub fn is_network(&self) -> bool {
        if let Operation::Autostash(op) = self {
            return op.is_network();
        }
        matches!(
            self,
            Operation::Fetch { .. }
                | Operation::Pull(_)
                | Operation::Push(_)
                | Operation::DeleteRemoteBranch { .. }
                | Operation::PushTag { .. }
                | Operation::UpdateSubmodules
                | Operation::LfsPull
                | Operation::AddSubmodule { .. }
                | Operation::Maintenance
                | Operation::WriteCommitGraph
                | Operation::FetchRefspec { .. }
                | Operation::Unshallow
                | Operation::UpdateSubmodule(_)
                | Operation::LfsLock(_)
                | Operation::LfsUnlock { .. }
        ) || matches!(self, Operation::RebaseStack { push, .. } if !push.is_empty())
            || matches!(
                self,
                Operation::RemoveWorktreeAndBranch {
                    remote: Some(_),
                    ..
                }
            )
    }

    /// Cómo se reparte el avance de sus etapas (SYNC-05).
    pub fn progress_kind(&self) -> ProgressKind {
        match self {
            Operation::Autostash(op) => op.progress_kind(),
            Operation::Fetch { .. }
            | Operation::Pull(_)
            | Operation::FetchRefspec { .. }
            | Operation::Unshallow => ProgressKind::Fetch,
            Operation::Push(_) | Operation::PushTag { .. } => ProgressKind::Push,
            Operation::Checkout { .. } => ProgressKind::Checkout,
            _ => ProgressKind::Other,
        }
    }

    /// Se puede cancelar mientras corre: las de red y las que ejecutan hooks
    /// que pueden tardar (HOOK-02).
    pub fn is_cancelable(&self) -> bool {
        match self {
            Operation::Autostash(op) => op.is_cancelable(),
            Operation::Commit(options) => !options.no_verify,
            op => op.is_network(),
        }
    }

    /// Ejecuta la operación (bloqueante: llamar desde un hilo de fondo).
    #[allow(clippy::too_many_lines, reason = "un brazo por operación")]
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
            Operation::Ignore { pattern, untrack } => git.ignore(pattern, *untrack),
            Operation::Commit(options) => git.commit_cancelable(options, cancel, on_progress),
            Operation::ComposeCommits { groups, options } => git
                .commit_staged_in_groups(groups, options)
                .map(|_| CmdOutput::default()),
            Operation::CreateBranch {
                name,
                start,
                checkout,
            } => git.create_branch(name, start, *checkout),
            Operation::Checkout {
                target,
                detach,
                changes,
            } => git.checkout_with_progress(target, *detach, *changes, cancel, on_progress),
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
            Operation::Merge { target, mode } => git.merge(target, *mode, None),
            Operation::Rebase { onto, branch } => git.rebase(onto, branch.as_deref()),
            Operation::RebaseFrom { onto, base } => git.rebase_from(onto, *base),
            Operation::RebaseInteractive { base, steps }
            | Operation::SquashCommits { base, steps }
            | Operation::ReorderCommits { base, steps, .. } => git.rebase_interactive(base, steps),
            Operation::CherryPick(commits) => git.cherry_pick(commits),
            Operation::CherryPickOnto {
                branch,
                commits,
                changes,
            } => git.cherry_pick_onto(branch, commits, *changes),
            Operation::FastForward { branch, to } => git.fast_forward(branch, to),
            Operation::MoveBranch { branch, to } => git.move_branch(branch, to),
            Operation::Revert { commit, mainline } => git.revert(*commit, *mainline),
            Operation::Reset { target, mode } => git.reset(*mode, *target),
            Operation::Continue(sequence) => git
                .sequence_continue(*sequence)
                .and_then(|out| resume_gitflow(git, out)),
            Operation::ContinueEdit => git.continue_edit(),
            Operation::ContinueMerge { message } => git
                .continue_merge_with(message)
                .and_then(|out| resume_gitflow(git, out)),
            Operation::Abort(sequence) => {
                git.gitflow_forget();
                git.sequence_abort(*sequence)
            }
            Operation::Skip(sequence) => git.sequence_skip(*sequence),
            Operation::Resolve {
                paths,
                side: Some(side),
            } => git.resolve_with(paths, *side),
            Operation::Resolve { paths, side: None } => git.mark_resolved(paths),
            Operation::WriteResolution { path, content } => git.write_resolution(path, content),
            Operation::RestoreFiles { commit, paths } => git.restore_files(*commit, paths),
            Operation::ApplyPatchFile { file, am } => git.apply_patch_file(file, *am),
            Operation::AddWorktree {
                path,
                branch,
                new_branch,
            } => git.worktree_add(path, branch, *new_branch),
            Operation::RemoveWorktree { path, force } => git.worktree_remove(path, *force),
            Operation::AddWorktreeAt {
                path,
                branch,
                start,
            } => git.worktree_add_at(path, branch.as_deref(), &start.to_string()),
            Operation::RemoveWorktreeAndBranch {
                path,
                branch,
                remote,
            } => {
                if let Some((remote, name)) = remote {
                    git.check_branch_kept_elsewhere(branch, remote, name)?;
                }
                git.worktree_remove(path, false)?;
                let out = git.delete_branch(branch, false)?;
                match remote {
                    Some((remote, name)) => {
                        git.delete_remote_branch(remote, name, cancel, on_progress)
                    }
                    None => Ok(out),
                }
            }
            Operation::UpdateSubmodules => git.submodule_update(true, cancel, on_progress),
            Operation::LfsPull => git.lfs_pull(cancel, on_progress),
            Operation::MoveWorktree { from, to } => git.worktree_move(from, to),
            Operation::LockWorktree { path, reason } => git.worktree_lock(path, reason.as_deref()),
            Operation::UnlockWorktree(path) => git.worktree_unlock(path),
            Operation::AddSubmodule { url, path, branch } => {
                git.submodule_add(url, path, branch.as_deref(), cancel, on_progress)
            }
            Operation::EditSubmodule {
                name,
                path,
                url,
                branch,
            } => git.submodule_edit(name, path, url, branch.as_deref()),
            Operation::RemoveSubmodule(path) => git.submodule_remove(path),
            Operation::FollowSubmodules(follow) => git.set_submodules_follow(*follow),
            Operation::LfsPrune => git.lfs_prune(),
            Operation::LfsInstall(state) => git.lfs_install(*state),
            Operation::Maintenance => git.maintenance(cancel, on_progress),
            Operation::ScheduleMaintenance(enable) => git.schedule_maintenance(*enable),
            Operation::WriteCommitGraph => git.write_commit_graph(cancel, on_progress),
            Operation::Gc => git.gc(cancel, on_progress),
            Operation::AddRemote { name, url } => git.remote_add(name, url),
            Operation::UseFork { url } => git.use_fork(url),
            Operation::PruneGoneBranches { keep } => {
                git.prune_gone_branches(&|name| freekraken_git_cli::is_protected(keep, name))
            }
            Operation::FetchRefspec { remote, refspec } => {
                git.fetch_refspec(remote, refspec, cancel, on_progress)
            }
            Operation::SparseCheckout(Some(dirs)) => git.sparse_checkout_set(dirs),
            Operation::SparseCheckout(None) => git.sparse_checkout_disable(),
            Operation::SparseReapply => git.sparse_checkout_reapply(),
            Operation::Unshallow => git.unshallow(cancel, on_progress),
            Operation::GitflowInit(config) => git.gitflow_init(config),
            Operation::GitflowStart { kind, name } => git.gitflow_start(*kind, name),
            Operation::GitflowFinish {
                kind,
                name,
                options,
            } => git.gitflow_finish(*kind, name, options),
            Operation::FastForwardTracking { include_current } => git
                .fast_forward_tracking(*include_current)
                .map(|moved| CmdOutput {
                    stdout: moved.iter().fold(String::new(), |mut out, m| {
                        let _ = writeln!(out, "{} → {}", m.branch, m.upstream);
                        out
                    }),
                    ..CmdOutput::default()
                }),
            Operation::RemoveRemote(name) => git.remote_remove(name),
            Operation::RenameRemote { old, new } => git.remote_rename(old, new),
            Operation::SetRemoteUrl { name, url } => git.remote_set_url(name, url),
            Operation::StashStaged { message } => {
                git.stash_staged(message.as_deref()).and_then(|stashed| {
                    if stashed {
                        Ok(CmdOutput::default())
                    } else {
                        Err(GitError::Backend(t("ops.nothing_staged")))
                    }
                })
            }
            Operation::StashApplyPaths { index, paths } => {
                done(git.stash_apply_paths(*index, paths))
            }
            Operation::AnnotateTag { name, message } => git.annotate_tag(name, message),
            Operation::CreateTask {
                path,
                branch,
                base,
                task,
            } => git.task_create(path, branch, base, task),
            Operation::MergeTask {
                branch,
                base,
                mode,
                message,
            } => git.task_merge(branch, base, *mode, message),
            Operation::DiscardTask {
                path,
                branch,
                keep_ignored,
                ..
            } => git.task_discard(path, branch, *keep_ignored),
            Operation::StashPatch { patch, message } => {
                done(git.stash_patch(patch, message.as_deref()))
            }
            Operation::RewordHead { message } => git.reword_head(message, false),
            Operation::SetLocalConfig { entries } => done(git.set_local_config(entries)),
            Operation::Autostash(op) => {
                let git = git
                    .clone()
                    .with_config("rebase.autoStash", "true")
                    .with_config("merge.autoStash", "true");
                op.execute(&git, cancel, on_progress)
            }
            Operation::RevertCommits(commits) => git.revert_many(commits),
            Operation::CherryPickToNewBranch {
                name,
                start,
                commits,
                changes,
            } => git.cherry_pick_to_new_branch(name, start, commits, *changes),
            Operation::UpdateSubmodule(path) => {
                git.submodule_update_path(path, cancel, on_progress)
            }
            Operation::LfsTrack(pattern) => git.lfs_track(pattern),
            Operation::LfsUntrack(pattern) => git.lfs_untrack(pattern),
            Operation::LfsLock(path) => git.lfs_lock(path),
            Operation::LfsUnlock { path, force } => git.lfs_unlock(path, *force),
            Operation::CommitPaths { paths, options } => git.commit_paths(options, paths),
            Operation::RebaseStack {
                onto,
                top,
                above,
                remote,
                push,
            } => git.rebase_stack(
                onto,
                top,
                above,
                Some((remote.as_str(), push.as_slice())),
                cancel,
                on_progress,
            ),
        }
    }
}

/// Tras continuar un merge o un rebase, sigue con el final de gitflow que
/// se había detenido en él (si lo hay).
fn resume_gitflow(git: &GitCli, out: CmdOutput) -> Result<CmdOutput> {
    match git.gitflow_resume()? {
        Some(more) => Ok(CmdOutput {
            stdout: [out.stdout, more.stdout].concat(),
            stderr: [out.stderr, more.stderr].concat(),
        }),
        None => Ok(out),
    }
}

fn count_label(key: &str, count: usize) -> String {
    freekraken_i18n::t_count(key, count, &[])
}

/// La secuencia que continúa, aborta o salta una operación a medias.
pub fn sequence_of(kind: freekraken_git::InProgressKind) -> Option<Sequence> {
    use freekraken_git::InProgressKind as K;
    match kind {
        K::Merge => Some(Sequence::Merge),
        K::Rebase => Some(Sequence::Rebase),
        K::CherryPick => Some(Sequence::CherryPick),
        K::Revert => Some(Sequence::Revert),
        K::ApplyMailbox => Some(Sequence::ApplyMailbox),
        K::Bisect => None,
    }
}

/// Entrada del diario: refs antes y después de una operación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    pub label: String,
    pub before: RefState,
    pub after: RefState,
    /// Mensaje del commit que creó la operación, para devolverlo a la caja
    /// de commit si se deshace.
    pub message: Option<String>,
    /// Worktree de tarea que la operación creó o quitó.
    pub worktree: Option<TaskWorktree>,
    /// Lo que borró una operación que no mueve refs locales.
    pub rescue: Option<Rescue>,
}

/// Lo que se apunta de una operación que se puede deshacer.
pub(crate) struct Recorded {
    pub before: RefState,
    pub after: RefState,
    pub rescue: Option<Rescue>,
}

/// Lo que se apunta de una operación en el Activity Log y la auditoría.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpRecord {
    /// Comandos de git que cambiaron algo, en orden.
    pub commands: Vec<String>,
    /// Código de salida de git (`None`: no llegó a ejecutarse o se canceló).
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    /// Refs que cambiaron, una por línea (`<commit> <ref>`), antes y después.
    pub refs: Option<(String, String)>,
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
    /// Falló pero dejó una operación a medias (conflictos por resolver):
    /// no es un error para el usuario, toca resolver y continuar.
    pub stopped: bool,
    /// Se deshizo un commit: su mensaje.
    pub restored_message: Option<String>,
    pub record: OpRecord,
}

/// Operación en curso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningOp {
    pub label: String,
    pub progress: Option<Progress>,
    /// Usa la red y se puede cancelar.
    pub network: bool,
    /// Se puede cancelar (las de red y las que ejecutan hooks).
    pub cancelable: bool,
    /// Avance total ponderado por etapas, en porcentaje (SYNC-05).
    pub overall: Option<u8>,
    /// Últimas líneas de salida en vivo (hooks, avisos del remoto; HOOK-02).
    pub output: Vec<String>,
}

/// Lo que se ejecuta en segundo plano.
pub(crate) enum Job {
    Run(Operation),
    /// Lleva las refs de `from` a `to` (deshacer o rehacer).
    Restore {
        label: String,
        from: RefState,
        to: RefState,
        /// Worktree de tarea y si debe existir al terminar.
        worktree: Option<(TaskWorktree, bool)>,
        /// Lo guardado de una operación que no mueve refs, y si se deshace
        /// (`true`) o se rehace.
        rescue: Option<Box<(Rescue, bool)>>,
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
        match self {
            Job::Run(op) => op.is_network(),
            Job::Restore { rescue, .. } => {
                rescue.as_ref().is_some_and(|saved| saved.0.is_network())
            }
        }
    }

    pub fn is_cancelable(&self) -> bool {
        match self {
            Job::Run(op) => op.is_cancelable(),
            Job::Restore { .. } => self.is_network(),
        }
    }

    pub fn progress_kind(&self) -> ProgressKind {
        match self {
            Job::Run(op) => op.progress_kind(),
            Job::Restore { .. } => ProgressKind::Other,
        }
    }
}

/// Ejecuta un trabajo y, si corresponde, saca las fotos para el diario.
pub(crate) fn run_job(
    job: &Job,
    git: &GitCli,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> (Result<CmdOutput>, Option<Recorded>, OpRecord) {
    let trace = CommandTrace::default();
    let git = git.clone().with_trace(trace.clone());
    let tracks_refs = match job {
        Job::Run(op) => op.undoable() || op.is_network(),
        Job::Restore { .. } => true,
    };
    let before = tracks_refs.then(|| git.ref_state().ok()).flatten();
    let started = std::time::Instant::now();
    let (result, recorded) = execute_job(job, &git, before.as_ref(), cancel, on_progress);
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let refs = before
        .zip(git.ref_state().ok().filter(|_| tracks_refs))
        .and_then(|(before, after)| describe_changes(&before, &after));
    let record = OpRecord {
        commands: trace.commands(),
        exit_code: match &result {
            Ok(_) => Some(0),
            Err(freekraken_git::GitError::Command { code, .. }) => *code,
            Err(_) => None,
        },
        duration_ms,
        refs,
    };
    (result, recorded, record)
}

/// Las refs (y HEAD) que cambiaron, en dos listas de igual orden.
fn describe_changes(before: &RefState, after: &RefState) -> Option<(String, String)> {
    let line = |oid: Option<Oid>, name: &str| match oid {
        Some(oid) => format!("{oid} {name}"),
        None => format!("- {name}"),
    };
    let (mut old, mut new) = (Vec::new(), Vec::new());
    if before.head != after.head {
        let head = |head: &HeadRef| match head {
            HeadRef::Branch(name) => format!("{name} HEAD"),
            HeadRef::Detached(oid) => format!("{oid} HEAD"),
        };
        old.push(head(&before.head));
        new.push(head(&after.head));
    }
    for (name, was, is) in before.changes(after) {
        old.push(line(was, &name));
        new.push(line(is, &name));
    }
    (!old.is_empty()).then(|| (old.join("\n"), new.join("\n")))
}

fn execute_job(
    job: &Job,
    git: &GitCli,
    before: Option<&RefState>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> (Result<CmdOutput>, Option<Recorded>) {
    match job {
        Job::Run(op) => {
            let before = before.filter(|_| op.undoable()).cloned();
            let rescue = op.rescue(git);
            let result = op.execute(git, cancel, on_progress);
            let recorded = match (&result, before, rescue) {
                (Ok(_), Some(before), Some(mut rescue)) => match git.rescue_settle(&mut rescue) {
                    Ok(()) => Some(Recorded {
                        after: before.clone(),
                        before,
                        rescue: Some(rescue),
                    }),
                    Err(err) => {
                        tracing::warn!(%err, "no se podrá deshacer");
                        None
                    }
                },
                (Ok(_), Some(before), None) => git
                    .ref_state()
                    .ok()
                    .filter(|after| !before.same_as(after))
                    .map(|after| Recorded {
                        before,
                        after,
                        rescue: None,
                    }),
                _ => None,
            };
            (result, recorded)
        }
        Job::Restore {
            rescue: Some(saved),
            ..
        } => {
            let (rescue, undo) = saved.as_ref();
            let result = if *undo {
                git.rescue_undo(rescue, cancel, on_progress)
            } else {
                git.rescue_redo(rescue, cancel, on_progress)
            };
            (result, None)
        }
        Job::Restore {
            from, to, worktree, ..
        } => (restore(git, from, to, worktree.as_ref()), None),
    }
}

/// Devuelve las refs y, si hace falta, quita o recrea el worktree de una
/// tarea: se quita antes de borrar su rama y se recrea después de recuperarla.
fn restore(
    git: &GitCli,
    from: &RefState,
    to: &RefState,
    worktree: Option<&(TaskWorktree, bool)>,
) -> Result<CmdOutput> {
    match worktree {
        None => git.restore_refs(from, to).map(|()| CmdOutput::default()),
        Some((wt, true)) => {
            git.restore_refs(from, to)?;
            git.task_restore(&wt.path, &wt.branch, wt.base.as_deref(), wt.task.as_deref())
        }
        Some((wt, false)) => {
            git.task_park(&wt.path, &wt.branch, wt.keep_ignored)?;
            git.restore_refs(from, to).map(|()| CmdOutput::default())
        }
    }
}
