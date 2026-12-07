//! Tests con repos jj reales. Se saltan si no hay `jj` (en el `PATH` o en
//! `$FREEKRAKEN_JJ`) o si es más antiguo que [`MIN_VERSION`].

use freekraken_git::FileStatus;
use freekraken_test_support::TestRepo;
use pretty_assertions::assert_eq;

use crate::{JjBackend as _, JjCli, JjCommand, RebaseMode, find_program, find_workspace};

/// Repo Git con dos commits convertido en repo jj colocado.
struct JjRepo {
    git: TestRepo,
    cli: JjCli,
    /// Configuración de usuario vacía: no se lee la del usuario real.
    _config: tempfile::TempDir,
}

impl JjRepo {
    fn new() -> Option<Self> {
        let Some(program) = find_program() else {
            eprintln!("jj no está instalado: se salta el test");
            return None;
        };
        let git = TestRepo::new();
        git.commit("README.md", "hola\n", "Primer commit");
        git.commit("src/lib.rs", "fn a() {}\n", "Agrega lib");
        let config = tempfile::tempdir().expect("tempdir");
        let cli = JjCli::new(git.path())
            .with_program(program)
            .with_env("JJ_CONFIG", config.path())
            .with_env("HOME", git.path())
            .with_env("JJ_USER", "Ana Prueba")
            .with_env("JJ_EMAIL", "ana@example.com")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null");
        if let Err(err) = cli.check_version() {
            eprintln!("se salta el test: {err}");
            return None;
        }
        cli.init_colocated().expect("jj git init --colocate");
        Some(Self {
            git,
            cli,
            _config: config,
        })
    }

    fn all(&self) -> crate::JjSnapshot {
        self.cli.snapshot(Some("all()"), 100).expect("snapshot")
    }

    fn run(&self, command: &JjCommand) -> String {
        self.cli
            .execute(command)
            .unwrap_or_else(|err| panic!("{command:?} falló: {err}"))
    }

    fn working_copy(&self) -> crate::Change {
        self.all().working_copy().cloned().expect("working copy")
    }
}

#[test]
fn colocated_repos_are_detected_and_read() {
    let Some(repo) = JjRepo::new() else { return };
    let found = find_workspace(repo.git.path()).expect("workspace jj");
    assert!(found.colocated);

    let snapshot = repo.cli.snapshot(None, 100).expect("snapshot");
    let wc = snapshot.working_copy().expect("working copy");
    assert!(
        wc.empty,
        "el working copy de un repo recién colocado está vacío"
    );
    let head = repo.git.head();
    assert_eq!(wc.parents, vec![head.clone()]);
    let parent = snapshot.change_by_commit(&head).expect("commit de main");
    assert_eq!(parent.summary(), "Agrega lib");
    assert_eq!(parent.bookmarks, vec!["main"]);
    assert_eq!(parent.author.email, "ana@example.com");
    assert!(parent.oid().is_some());
    assert!(
        snapshot
            .bookmarks
            .iter()
            .any(|b| b.name == "main" && b.remote.is_none())
    );
    assert!(snapshot.current_operation().is_some());
    // Los changes van de hijos a padres.
    let pos = |id: &str| snapshot.changes.iter().position(|c| c.commit_id == id);
    assert!(pos(&wc.commit_id) < pos(&head));
}

#[test]
fn working_copy_edits_are_snapshotted_and_listed() {
    let Some(repo) = JjRepo::new() else { return };
    repo.git.write("README.md", "hola mundo\n");
    repo.git.write("nuevo.txt", "nuevo\n");
    let wc = repo.working_copy();
    assert!(!wc.empty);
    let mut files = repo.cli.changed_files(wc.revset()).expect("archivos");
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let summary: Vec<(String, FileStatus)> =
        files.into_iter().map(|f| (f.path, f.status)).collect();
    assert_eq!(
        summary,
        vec![
            ("README.md".to_owned(), FileStatus::Modified),
            ("nuevo.txt".to_owned(), FileStatus::Added),
        ]
    );
    // El commit del working copy es un commit Git real: gix puede leerlo.
    assert_eq!(repo.git.git(&["cat-file", "-t", &wc.commit_id]), "commit");
}

#[test]
fn new_describe_and_undo() {
    let Some(repo) = JjRepo::new() else { return };
    let first = repo.working_copy();
    repo.run(&JjCommand::Describe {
        revision: first.revset().to_owned(),
        message: "Primera \"idea\"\n\nCon cuerpo".into(),
    });
    let described = repo.working_copy();
    assert_eq!(described.change_id, first.change_id);
    assert_eq!(described.summary(), "Primera \"idea\"");
    assert_eq!(
        repo.cli
            .description(described.revset())
            .expect("descripción"),
        "Primera \"idea\"\n\nCon cuerpo\n"
    );

    repo.run(&JjCommand::New {
        parents: Vec::new(),
        message: Some("Segunda".into()),
    });
    let second = repo.working_copy();
    assert_ne!(second.change_id, first.change_id);
    assert_eq!(second.parents, vec![described.commit_id.clone()]);

    // Deshacer vuelve al change anterior; rehacer, al nuevo.
    repo.run(&JjCommand::Undo);
    assert_eq!(repo.working_copy().change_id, first.change_id);
    repo.run(&JjCommand::Redo);
    assert_eq!(repo.working_copy().change_id, second.change_id);
}

#[test]
fn squash_split_and_abandon() {
    let Some(repo) = JjRepo::new() else { return };
    repo.git.write("a.txt", "a\n");
    repo.git.write("b.txt", "b\n");
    let wc = repo.working_copy();

    // Split: `a.txt` pasa a un change nuevo con el mensaje; `b.txt` se queda.
    repo.run(&JjCommand::Split {
        revision: wc.revset().to_owned(),
        paths: vec!["a.txt".into()],
        message: "Solo a".into(),
    });
    let snapshot = repo.all();
    let first = snapshot
        .changes
        .iter()
        .find(|c| c.summary() == "Solo a")
        .expect("change separado");
    let files = repo.cli.changed_files(first.revset()).expect("archivos");
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        vec!["a.txt"]
    );
    let rest = snapshot.working_copy().expect("working copy");
    assert_eq!(rest.parents, vec![first.commit_id.clone()]);

    // Squash del working copy en su padre: el padre lleva los dos archivos.
    repo.run(&JjCommand::Squash {
        from: rest.revset().to_owned(),
        into: None,
        message: None,
    });
    let snapshot = repo.all();
    let merged = snapshot
        .changes
        .iter()
        .find(|c| c.change_id == first.change_id)
        .expect("change con los dos archivos");
    assert_eq!(
        repo.cli
            .changed_files(merged.revset())
            .expect("archivos")
            .len(),
        2
    );

    // Abandonar el change deja sus archivos fuera del historial.
    repo.run(&JjCommand::Abandon {
        revision: merged.revset().to_owned(),
    });
    let snapshot = repo.all();
    assert!(
        snapshot
            .changes
            .iter()
            .all(|c| c.change_id != first.change_id)
    );
}

#[test]
fn rebase_edit_and_bookmarks() {
    let Some(repo) = JjRepo::new() else { return };
    let head = repo.git.head();
    let root_commit = repo.git.git(&["rev-parse", "HEAD~1"]);
    repo.git.write("x.txt", "x\n");
    let wc = repo.working_copy();

    repo.run(&JjCommand::Rebase {
        revision: wc.revset().to_owned(),
        onto: root_commit.clone(),
        mode: RebaseMode::Revision,
    });
    assert_eq!(repo.working_copy().parents, vec![root_commit.clone()]);

    repo.run(&JjCommand::CreateBookmark {
        name: "tema/x".into(),
        revision: "@".into(),
    });
    let wc = repo.working_copy();
    assert_eq!(wc.bookmarks, vec!["tema/x"]);

    // Mover un bookmark existente a otro change (hacia atrás también vale).
    repo.run(&JjCommand::SetBookmark {
        name: "tema/x".into(),
        revision: head.clone(),
    });
    let snapshot = repo.all();
    assert!(snapshot.working_copy().expect("wc").bookmarks.is_empty());
    let target = snapshot.change_by_commit(&head).expect("main");
    assert!(target.bookmarks.contains(&"tema/x".to_owned()));

    repo.run(&JjCommand::DeleteBookmark {
        name: "tema/x".into(),
    });
    assert!(repo.all().bookmarks.iter().all(|b| b.name != "tema/x"));

    // Editar otro change lo convierte en el working copy.
    let main_change = repo.all().change_by_commit(&head).cloned().expect("main");
    repo.run(&JjCommand::Edit {
        revision: main_change.revset().to_owned(),
    });
    assert_eq!(repo.working_copy().change_id, main_change.change_id);
}

#[test]
fn operations_can_be_restored_and_reverted() {
    let Some(repo) = JjRepo::new() else { return };
    let before = repo.all();
    let op = before
        .current_operation()
        .cloned()
        .expect("operación actual");
    repo.run(&JjCommand::New {
        parents: Vec::new(),
        message: None,
    });
    repo.run(&JjCommand::New {
        parents: Vec::new(),
        message: None,
    });
    assert_ne!(
        repo.working_copy().change_id,
        before.working_copy().expect("wc").change_id
    );

    repo.run(&JjCommand::RestoreOperation { id: op.id.clone() });
    assert_eq!(
        repo.working_copy().change_id,
        before.working_copy().expect("wc").change_id
    );

    // Revertir la restauración la deja sin efecto.
    let restore = repo
        .all()
        .current_operation()
        .cloned()
        .expect("restauración");
    assert!(!restore.description.is_empty());
    repo.run(&JjCommand::RevertOperation { id: restore.id });
    assert_ne!(
        repo.working_copy().change_id,
        before.working_copy().expect("wc").change_id
    );
}

#[test]
fn fetch_and_push_through_a_local_remote() {
    let Some(repo) = JjRepo::new() else { return };
    let remote = TestRepo::bare();
    let url = remote.path().display().to_string();
    repo.git.git(&["remote", "add", "origin", &url]);
    repo.git.write("z.txt", "z\n");
    repo.run(&JjCommand::Describe {
        revision: "@".into(),
        message: "Para subir".into(),
    });
    repo.run(&JjCommand::CreateBookmark {
        name: "subir".into(),
        revision: "@".into(),
    });
    let wc = repo.working_copy();
    repo.run(&JjCommand::GitPush {
        remote: Some("origin".into()),
        bookmark: Some("subir".into()),
    });
    assert_eq!(remote.git(&["rev-parse", "refs/heads/subir"]), wc.commit_id);

    repo.run(&JjCommand::GitFetch {
        remote: Some("origin".into()),
    });
    let snapshot = repo.all();
    assert!(
        snapshot
            .bookmarks
            .iter()
            .any(|b| b.name == "subir" && b.remote.as_deref() == Some("origin"))
    );
}

#[test]
fn errors_carry_the_jj_message() {
    let Some(repo) = JjRepo::new() else { return };
    let err = repo
        .cli
        .execute(&JjCommand::Edit {
            revision: "no-existe-este-change".into(),
        })
        .expect_err("revisión inexistente");
    match err {
        crate::JjError::Command {
            command, stderr, ..
        } => {
            assert_eq!(command, "edit");
            assert!(!stderr.is_empty());
        }
        other => panic!("error inesperado: {other}"),
    }
}
