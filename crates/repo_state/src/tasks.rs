//! Tarjetas de estado de los worktrees y nombres para una tarea nueva
//! (sesiones de agentes de código, AGENT-01 y AGENT-02).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{CommitInfo, LogQuery, Oid, RefsSnapshot, StatusSummary, Worktree};
use freekraken_git_cli::{BASE_KEY, TASK_KEY};

use crate::Repository;

/// Lo que muestra la tarjeta de un worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeCard {
    pub path: PathBuf,
    pub is_main: bool,
    pub locked: bool,
    pub branch: Option<String>,
    pub head: Option<Oid>,
    /// Nombre de la tarea, si se creó como tarea.
    pub task: Option<String>,
    /// Rama base: la apuntada al crear la tarea o, si no, la del worktree
    /// principal.
    pub base: Option<String>,
    /// Cambios sin commitear.
    pub changes: Option<StatusSummary>,
    pub last_commit: Option<CommitInfo>,
    /// Commits por delante y por detrás de la base.
    pub ahead_behind: Option<(u32, u32)>,
    /// No se pudo leer el worktree (carpeta borrada, repo dañado…).
    pub error: Option<String>,
}

impl WorktreeCard {
    /// Nombre visible: la tarea o la carpeta.
    pub fn title(&self) -> String {
        self.task.clone().unwrap_or_else(|| {
            self.path.file_name().map_or_else(
                || self.path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            )
        })
    }

    /// Se puede revisar, fusionar o descartar: un worktree enlazado con rama
    /// y base distinta de ella.
    pub fn is_task(&self) -> bool {
        !self.is_main
            && self
                .branch
                .as_deref()
                .is_some_and(|b| self.base.as_deref().is_some_and(|base| base != b))
    }
}

/// Lee el estado de `worktree`. `refs` es la foto del repo (ramas y
/// worktrees, compartidos entre todos ellos). Bloqueante: llamar desde un
/// hilo de fondo.
pub fn load_card(worktree: &Worktree, refs: &RefsSnapshot, cancel: &AtomicBool) -> WorktreeCard {
    let mut card = WorktreeCard {
        path: worktree.path.clone(),
        is_main: worktree.is_main,
        locked: worktree.locked,
        branch: worktree.branch.clone(),
        head: worktree.head,
        task: None,
        base: None,
        changes: None,
        last_commit: None,
        ahead_behind: None,
        error: None,
    };
    let reader = match Repository::open(&worktree.path) {
        Ok(reader) => reader,
        Err(err) => {
            card.error = Some(err.to_string());
            return card;
        }
    };
    if let Some(branch) = &worktree.branch {
        card.task = reader.config_string(&format!("branch.{branch}.{TASK_KEY}"));
        card.base = reader
            .config_string(&format!("branch.{branch}.{BASE_KEY}"))
            .or_else(|| default_base(refs, branch));
    }
    match reader.status(cancel) {
        Ok(status) => card.changes = Some(status),
        Err(err) => card.error = Some(err.to_string()),
    }
    if let Some(head) = worktree.head {
        let query = LogQuery {
            tips: vec![head],
            limit: Some(1),
        };
        card.last_commit = reader.log(&query, cancel).ok().and_then(|mut l| l.pop());
        let base_tip = card.base.as_deref().and_then(|base| {
            refs.branches
                .iter()
                .find(|b| b.name == base)
                .map(|b| b.target)
        });
        if !worktree.is_main
            && let Some(base_tip) = base_tip
        {
            card.ahead_behind = reader.ahead_behind(head, base_tip).ok();
        }
    }
    card
}

/// Base por defecto de un worktree que no se creó como tarea: la rama del
/// worktree principal, si es otra.
fn default_base(refs: &RefsSnapshot, branch: &str) -> Option<String> {
    refs.worktrees
        .iter()
        .find(|w| w.is_main)
        .and_then(|w| w.branch.clone())
        .or_else(|| refs.head.branch_name().map(str::to_owned))
        .filter(|base| base != branch)
}

/// Rama y carpeta propuestas para una tarea: `tarea/<nombre>` y una carpeta
/// hermana del repo, `<repo>-<nombre>`.
pub fn suggest_task_names(root: &Path, task: &str) -> (String, PathBuf) {
    let slug: String = freekraken_git::sanitize_branch_name(&task.to_lowercase())
        .replace('/', "-")
        .chars()
        .take(48)
        .collect();
    let slug = slug.trim_matches(['-', '.']).to_owned();
    let slug = if slug.is_empty() {
        "tarea".to_owned()
    } else {
        slug
    };
    let repo = root
        .file_name()
        .map_or_else(|| "repo".to_owned(), |n| n.to_string_lossy().into_owned());
    (
        format!("task/{slug}"),
        root.with_file_name(format!("{repo}-{slug}")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Operation;
    use freekraken_git::{Branch, Head};
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    fn refs(main_branch: Option<&str>) -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Branch {
                name: "otra".into(),
                oid: None,
            },
            branches: vec![Branch {
                name: "main".into(),
                target: Oid::ZERO,
                upstream: None,
                ahead_behind: None,
                is_head: false,
            }],
            remote_branches: vec![],
            tags: vec![],
            stashes: vec![],
            remotes: vec![],
            worktrees: vec![Worktree {
                path: "/r".into(),
                branch: main_branch.map(str::to_owned),
                head: None,
                is_main: true,
                locked: false,
            }],
            submodules: vec![],
            extra: freekraken_git::ExtraRefs::default(),
        }
    }

    #[test]
    fn suggests_a_branch_and_a_sibling_folder() {
        let (branch, path) = suggest_task_names(Path::new("/src/app"), "Arreglar el login: 2FA");
        assert_eq!(branch, "task/arreglar-el-login-2fa");
        assert_eq!(path, PathBuf::from("/src/app-arreglar-el-login-2fa"));
        let (branch, _) = suggest_task_names(Path::new("/src/app"), "***");
        assert_eq!(branch, "task/tarea");
    }

    #[test]
    fn the_default_base_is_the_main_worktree_branch() {
        assert_eq!(
            default_base(&refs(Some("main")), "x").as_deref(),
            Some("main")
        );
        assert_eq!(default_base(&refs(Some("main")), "main"), None);
        // Sin rama en el principal (HEAD suelto), la del repo abierto.
        assert_eq!(default_base(&refs(None), "x").as_deref(), Some("otra"));
    }

    #[test]
    fn only_linked_worktrees_with_a_base_are_tasks() {
        let card = |is_main: bool, branch: Option<&str>, base: Option<&str>| WorktreeCard {
            path: "/r/wt".into(),
            is_main,
            locked: false,
            branch: branch.map(str::to_owned),
            head: None,
            task: None,
            base: base.map(str::to_owned),
            changes: None,
            last_commit: None,
            ahead_behind: None,
            error: None,
        };
        assert!(card(false, Some("t"), Some("main")).is_task());
        assert!(!card(true, Some("t"), Some("main")).is_task());
        assert!(!card(false, None, Some("main")).is_task());
        assert!(!card(false, Some("main"), Some("main")).is_task());
        assert_eq!(card(false, None, None).title(), "wt");
    }

    /// Repo con un commit y el `Repository` de su worktree principal.
    fn open(cx: &mut gpui::TestAppContext, repo: &TestRepo) -> gpui::Entity<Repository> {
        use gpui::AppContext as _;
        let reader = Repository::open(repo.path()).unwrap();
        let env = repo.isolated_env();
        let entity = cx.new(|cx| {
            let mut this = Repository::new(reader, false, cx);
            this.configure_git(|git| {
                env.into_iter()
                    .fold(git.without_trash(), |git, (k, v)| git.with_env(k, v))
            });
            this
        });
        cx.run_until_parked();
        entity
    }

    #[gpui::test]
    fn tasks_are_created_discarded_and_undone(cx: &mut gpui::TestAppContext) {
        let repo = TestRepo::new();
        repo.commit("a.txt", "uno\n", "Inicio");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tarea");
        let entity = open(cx, &repo);
        entity.update(cx, |r, cx| {
            r.run(
                Operation::CreateTask {
                    path: path.clone(),
                    branch: "task/x".into(),
                    base: "main".into(),
                    task: "Hacer x".into(),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert!(path.join("a.txt").is_file());

        // La tarjeta lee la tarea, la base, los cambios y el último commit.
        std::fs::write(path.join("b.txt"), "nuevo\n").unwrap();
        let refs = entity.read_with(cx, |r, _| r.snapshot().unwrap().refs.clone());
        let worktree = refs.worktrees.iter().find(|w| !w.is_main).unwrap().clone();
        let card = load_card(&worktree, &refs, &AtomicBool::new(false));
        assert_eq!(card.task.as_deref(), Some("Hacer x"));
        assert_eq!(card.base.as_deref(), Some("main"));
        assert_eq!(card.changes.as_ref().unwrap().untracked, 1);
        assert_eq!(card.last_commit.as_ref().unwrap().summary, "Inicio");
        assert_eq!(card.ahead_behind, Some((0, 0)));
        assert!(card.is_task());

        // Deshacer quitar la tarea la recupera con sus cambios sin commitear.
        entity.update(cx, |r, cx| {
            r.run(
                Operation::DiscardTask {
                    path: path.clone(),
                    branch: "task/x".into(),
                    base: Some("main".into()),
                    task: Some("Hacer x".into()),
                    keep_ignored: false,
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert!(!path.exists());
        assert!(
            !repo
                .git_output(&["rev-parse", "--verify", "task/x"])
                .status
                .success()
        );
        entity.update(cx, Repository::undo);
        cx.run_until_parked();
        assert_eq!(
            std::fs::read_to_string(path.join("b.txt")).unwrap(),
            "nuevo\n"
        );
        assert_eq!(
            repo.git(&["config", "branch.task/x.freekrakenTask"]),
            "Hacer x"
        );
        // Rehacer la vuelve a quitar; deshacer otra vez, a traer.
        entity.update(cx, Repository::redo);
        cx.run_until_parked();
        assert!(!path.exists());
        entity.update(cx, Repository::undo);
        cx.run_until_parked();
        assert!(path.join("b.txt").is_file());

        // Deshacer la creación quita el worktree y la rama.
        std::fs::remove_file(path.join("b.txt")).unwrap();
        entity.update(cx, Repository::undo);
        cx.run_until_parked();
        assert!(!path.exists());
        assert!(
            !repo
                .git_output(&["rev-parse", "--verify", "task/x"])
                .status
                .success()
        );
    }

    #[gpui::test]
    fn merging_a_task_can_be_undone(cx: &mut gpui::TestAppContext) {
        let repo = TestRepo::new();
        repo.commit("a.txt", "uno\n", "Inicio");
        let start = repo.head();
        repo.branch("task/y");
        let entity = open(cx, &repo);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("y");
        repo.git(&[
            "worktree",
            "add",
            "--quiet",
            path.to_str().unwrap(),
            "task/y",
        ]);
        std::fs::write(path.join("c.txt"), "c\n").unwrap();
        repo.git(&["-C", path.to_str().unwrap(), "add", "c.txt"]);
        repo.git(&["-C", path.to_str().unwrap(), "commit", "-qm", "Tarea y"]);
        entity.update(cx, |r, cx| {
            r.run(
                Operation::MergeTask {
                    branch: "task/y".into(),
                    base: "main".into(),
                    mode: freekraken_git_cli::TaskMerge::Squash,
                    message: "Tarea y en un commit".into(),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            repo.git(&["log", "-1", "--format=%s"]),
            "Tarea y en un commit"
        );
        let label = entity.read_with(cx, |r, _| r.undo_label().map(str::to_owned));
        assert!(label.is_some_and(|l| l.contains("task/y")));
        entity.update(cx, Repository::undo);
        cx.run_until_parked();
        assert_eq!(repo.git(&["rev-parse", "main"]), start);
    }
}
