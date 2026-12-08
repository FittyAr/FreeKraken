//! Tests con repos jj reales. Se saltan si no hay `jj` (en el `PATH` o en
//! `$FREEKRAKEN_JJ`) o si es más antiguo que [`MIN_VERSION`], salvo con
//! `FREEKRAKEN_JJ_REQUIRED` (la CI lo pone tras instalar jj): entonces fallan.

use freekraken_git::FileStatus;
use freekraken_test_support::TestRepo;
use pretty_assertions::assert_eq;

use crate::{
    JjBackend as _, JjCli, JjCommand, PartialSplit, RebaseMode, ResolveSide, SplitContent,
    find_program, find_workspace,
};

/// Avisa de que se salta un test, o falla si la CI exige `jj`.
fn skip(reason: &str) {
    assert!(
        std::env::var_os("FREEKRAKEN_JJ_REQUIRED").is_none(),
        "FREEKRAKEN_JJ_REQUIRED está puesto pero {reason}"
    );
    eprintln!("se salta el test: {reason}");
}

/// Ejecutor aislado de la configuración del usuario real.
fn test_cli(
    root: &std::path::Path,
    program: std::path::PathBuf,
    config: &std::path::Path,
) -> JjCli {
    // Configuración global de Git vacía y portable (`/dev/null` no sirve en
    // Windows). jj solo lee los `.toml` de `config`, así que no la ve.
    let git_config = config.join("gitconfig");
    std::fs::write(&git_config, "").expect("gitconfig vacío");
    JjCli::new(root)
        .with_program(program)
        .with_env("JJ_CONFIG", config)
        .with_env("HOME", root)
        .with_env("JJ_USER", "Ana Prueba")
        .with_env("JJ_EMAIL", "ana@example.com")
        .with_env("GIT_CONFIG_NOSYSTEM", "1")
        .with_env("GIT_CONFIG_GLOBAL", git_config)
}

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
            skip("jj no está instalado");
            return None;
        };
        let git = TestRepo::new();
        git.commit("README.md", "hola\n", "Primer commit");
        git.commit("src/lib.rs", "fn a() {}\n", "Agrega lib");
        let config = tempfile::tempdir().expect("tempdir");
        let cli = test_cli(git.path(), program, config.path());
        if let Err(err) = cli.check_version() {
            skip(&err.to_string());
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

#[test]
fn partial_splits_move_part_of_a_file_to_a_new_parent() {
    let Some(repo) = JjRepo::new() else { return };
    repo.git.write("README.md", "hola\nmundo\nfin\n");
    repo.git.write("b.txt", "b\n");
    let wc = repo.working_copy();
    let parent = wc.parents[0].clone();

    // Primera parte: solo la línea «mundo» de README.md.
    let output = repo
        .cli
        .split_partial(&PartialSplit {
            revision: wc.change_id.clone(),
            parent: parent.clone(),
            files: vec![(
                "README.md".into(),
                SplitContent::Bytes(b"hola\nmundo\n".to_vec()),
            )],
            message: "Solo mundo".into(),
        })
        .expect("split parcial");
    let _ = output;

    let snapshot = repo.all();
    let first = snapshot
        .changes
        .iter()
        .find(|c| c.summary() == "Solo mundo")
        .expect("primera parte");
    assert_eq!(first.parents, vec![parent]);
    assert_eq!(
        repo.cli
            .file_text(first.revset(), "README.md")
            .expect("contenido"),
        "hola\nmundo\n"
    );
    let rest = snapshot.working_copy().expect("working copy");
    assert_eq!(rest.change_id, wc.change_id, "el original sigue siendo @");
    assert_eq!(rest.parents, vec![first.commit_id.clone()]);
    let mut files: Vec<String> = repo
        .cli
        .changed_files(rest.revset())
        .expect("archivos")
        .into_iter()
        .map(|f| f.path)
        .collect();
    files.sort();
    assert_eq!(files, vec!["README.md", "b.txt"]);
    // El árbol de trabajo no cambia y el workspace temporal ya no existe.
    assert_eq!(
        std::fs::read_to_string(repo.git.path().join("README.md")).expect("leer"),
        "hola\nmundo\nfin\n"
    );
    let (workspaces, _) = repo.cli.run(&["workspace", "list"]).expect("workspaces");
    assert!(!workspaces.contains("freekraken-split"), "{workspaces}");
}

#[test]
fn conflicts_are_listed_shown_and_resolved() {
    let Some(repo) = JjRepo::new() else { return };
    let head = repo.git.head();
    repo.git.write("README.md", "lado a\n");
    repo.run(&JjCommand::Describe {
        revision: "@".into(),
        message: "A".into(),
    });
    let a = repo.working_copy();
    repo.run(&JjCommand::New {
        parents: vec![head],
        message: Some("B".into()),
    });
    repo.git.write("README.md", "lado b\n");
    let b = repo.working_copy();
    repo.run(&JjCommand::New {
        parents: vec![a.commit_id.clone(), b.change_id.clone()],
        message: Some("Fusión".into()),
    });
    let merge = repo.working_copy();
    assert!(merge.conflict, "el merge tiene conflicto");
    assert_eq!(merge.parents.len(), 2);

    assert_eq!(
        repo.cli
            .conflicted_files(merge.revset())
            .expect("conflictos"),
        vec!["README.md"]
    );
    let text = repo
        .cli
        .file_text(merge.revset(), "README.md")
        .expect("texto");
    assert!(text.contains("<<<<<<<"), "{text}");

    // El diff combinado compara con la fusión automática de los padres: el
    // conflicto es el mismo, así que no hay cambios que mostrar.
    let patch = repo
        .cli
        .diff_text(merge.revset(), "README.md")
        .expect("diff de jj");
    assert!(!patch.contains("<<<<<<<"), "{patch}");

    // Contra cada padre, el merge cambia README.md.
    for parent in &merge.parents {
        let files = repo
            .cli
            .changed_files_between(parent, merge.revset())
            .expect("archivos");
        assert!(files.iter().any(|f| f.path == "README.md"));
    }

    repo.run(&JjCommand::Resolve {
        revision: "@".into(),
        path: "README.md".into(),
        side: ResolveSide::Ours,
    });
    let resolved = repo.working_copy();
    assert!(!resolved.conflict);
    assert_eq!(
        std::fs::read_to_string(repo.git.path().join("README.md")).expect("leer"),
        "lado a\n"
    );
}

#[test]
fn conflicts_are_resolved_three_ways_in_any_change() {
    let Some(repo) = JjRepo::new() else { return };
    let head = repo.git.head();
    repo.git.write("README.md", "lado a\n");
    repo.run(&JjCommand::Describe {
        revision: "@".into(),
        message: "A".into(),
    });
    let a = repo.working_copy();
    repo.run(&JjCommand::New {
        parents: vec![head],
        message: Some("B".into()),
    });
    repo.git.write("README.md", "lado b\n");
    let b = repo.working_copy();
    repo.run(&JjCommand::New {
        parents: vec![a.commit_id.clone(), b.change_id.clone()],
        message: Some("Fusión".into()),
    });
    let merge = repo.working_copy();
    assert!(merge.conflict);
    // El working copy pasa a un hijo: la fusión ya no tiene working copy.
    repo.run(&JjCommand::New {
        parents: vec![merge.change_id.clone()],
        message: None,
    });

    // Marcas al estilo de git, con la base, para la herramienta de la app.
    let text = repo
        .cli
        .conflict_text(&merge.change_id, "README.md")
        .expect("texto");
    let doc = freekraken_git::ConflictDoc::parse(&text).expect("marcas de git");
    let hunk = doc.conflicts().next().expect("un bloque");
    assert_eq!(hunk.ours, ["lado a\n"]);
    assert_eq!(hunk.base.as_deref(), Some(&["hola\n".to_owned()][..]));
    assert_eq!(hunk.theirs, ["lado b\n"]);

    repo.cli
        .write_resolution(&merge.change_id, "README.md", b"lado a\nlado b\n")
        .expect("resolver");
    let snapshot = repo.all();
    let resolved = snapshot
        .changes
        .iter()
        .find(|c| c.change_id == merge.change_id)
        .expect("la fusión");
    assert!(!resolved.conflict, "sigue en conflicto");
    assert_eq!(resolved.description.trim(), "Fusión");
    assert_eq!(
        repo.cli
            .file_text(resolved.revset(), "README.md")
            .expect("contenido"),
        "lado a\nlado b\n"
    );
    // El hijo (working copy) se rebasó encima y ve la resolución.
    let wc = snapshot.working_copy().expect("working copy");
    assert_eq!(wc.parents, vec![resolved.commit_id.clone()]);
    assert!(!wc.conflict);
    assert_eq!(
        std::fs::read_to_string(repo.git.path().join("README.md")).expect("leer"),
        "lado a\nlado b\n"
    );
    // Ni el workspace temporal ni su change quedan a la vista.
    let (workspaces, _) = repo.cli.run(&["workspace", "list"]).expect("workspaces");
    assert!(!workspaces.contains("freekraken-resolve"), "{workspaces}");
    let children = snapshot
        .changes
        .iter()
        .filter(|c| c.parents.contains(&resolved.commit_id))
        .count();
    assert_eq!(children, 1, "solo el working copy cuelga de la fusión");
}

#[test]
fn the_working_copy_conflict_is_resolved_three_ways() {
    let Some(repo) = JjRepo::new() else { return };
    let head = repo.git.head();
    repo.git.write("README.md", "lado a\n");
    let a = repo.working_copy();
    repo.run(&JjCommand::New {
        parents: vec![head],
        message: None,
    });
    repo.git.write("README.md", "lado b\n");
    let b = repo.working_copy();
    repo.run(&JjCommand::New {
        parents: vec![a.change_id.clone(), b.change_id.clone()],
        message: None,
    });
    let merge = repo.working_copy();
    assert!(merge.conflict);
    repo.cli
        .write_resolution("@", "README.md", b"mezcla\n")
        .expect("resolver");
    let wc = repo.working_copy();
    assert_eq!(wc.change_id, merge.change_id);
    assert!(!wc.conflict);
    assert_eq!(
        std::fs::read_to_string(repo.git.path().join("README.md")).expect("leer"),
        "mezcla\n"
    );
}

#[test]
fn non_colocated_workspaces_can_be_colocated() {
    let Some(program) = find_program() else {
        skip("jj no está instalado");
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let config = tempfile::tempdir().expect("tempdir");
    let cli = test_cli(dir.path(), program, config.path());
    if let Err(err) = cli.check_version() {
        skip(&err.to_string());
        return;
    }
    cli.run(&["git", "init", "--no-colocate"])
        .expect("jj git init");
    let found = find_workspace(dir.path()).expect("workspace");
    assert!(!found.colocated);
    cli.colocate().expect("colocar");
    let found = find_workspace(dir.path()).expect("workspace");
    assert!(found.colocated);
    // La vista Git puede abrirlo como un repo normal.
    assert!(dir.path().join(".git").exists());
}
