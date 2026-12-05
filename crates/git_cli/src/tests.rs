use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{FileStatus, GitError, RepoReader as _, WipSide, partial_patch};
use freekraken_git_gix::GixRepo;
use freekraken_test_support::TestRepo;
use pretty_assertions::assert_eq;

use crate::{CommitOptions, GitCli, LocalChanges, PullMode, PushOptions, ResetMode};

fn cli(repo: &TestRepo) -> GitCli {
    repo.isolated_env()
        .into_iter()
        .fold(GitCli::new(repo.path()).without_trash(), |git, (k, v)| {
            git.with_env(k, v)
        })
}

fn reader(repo: &TestRepo) -> GixRepo {
    GixRepo::discover(repo.path()).unwrap()
}

/// Rutas con su letra de estado.
type Files = Vec<(String, char)>;

fn status_of(repo: &TestRepo) -> (Files, Files) {
    let status = reader(repo)
        .working_status(&AtomicBool::new(false))
        .unwrap();
    let list = |files: &[freekraken_git::WipFile]| {
        files
            .iter()
            .map(|f| (f.path.display().to_string(), f.status.letter()))
            .collect()
    };
    (list(&status.staged), list(&status.unstaged))
}

fn no_progress(_: crate::Progress) {}

#[test]
fn working_status_matches_git_status() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b.txt", "b\n", "Otro");
    repo.write("a.txt", "a2\n");
    repo.write("nuevo.txt", "n\n");
    repo.write("c.txt", "c\n");
    repo.git(&["add", "c.txt"]);
    std::fs::remove_file(repo.path().join("b.txt")).unwrap();

    let (staged, unstaged) = status_of(&repo);
    assert_eq!(staged, [("c.txt".to_owned(), 'A')]);
    assert_eq!(
        unstaged,
        [
            ("a.txt".to_owned(), 'M'),
            ("b.txt".to_owned(), 'D'),
            ("nuevo.txt".to_owned(), '?'),
        ]
    );
    let porcelain = repo.git(&["status", "--porcelain"]);
    assert_eq!(porcelain, " M a.txt\n D b.txt\nA  c.txt\n?? nuevo.txt");
}

#[test]
fn stage_unstage_and_commit() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("a.txt", "a2\n");
    repo.write("n.txt", "n\n");
    let git = cli(&repo);

    git.stage(&[PathBuf::from("a.txt"), PathBuf::from("n.txt")])
        .unwrap();
    let (staged, unstaged) = status_of(&repo);
    assert_eq!(staged.len(), 2);
    assert!(unstaged.is_empty());

    git.unstage(&[PathBuf::from("n.txt")]).unwrap();
    let (staged, _) = status_of(&repo);
    assert_eq!(staged, [("a.txt".to_owned(), 'M')]);

    let (oid, _) = git
        .commit(&CommitOptions {
            message: "Cambia a\n\nCuerpo del mensaje".into(),
            ..CommitOptions::default()
        })
        .unwrap();
    assert_eq!(oid.to_string(), repo.head());
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s|%b"]).trim(),
        "Cambia a|Cuerpo del mensaje"
    );

    // Amend cambia el mensaje y mantiene un solo commit encima de la base.
    let (amended, _) = git
        .commit(&CommitOptions {
            message: "Cambia a (corregido)".into(),
            amend: true,
            ..CommitOptions::default()
        })
        .unwrap();
    assert_ne!(amended, oid);
    assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]).trim(), "2");

    // Sin nada preparado git rechaza el commit.
    let err = git
        .commit(&CommitOptions {
            message: "Vacío".into(),
            ..CommitOptions::default()
        })
        .unwrap_err();
    assert!(matches!(err, GitError::Command { ref command, .. } if command == "commit"));
}

#[test]
fn unstage_works_before_the_first_commit() {
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n");
    let git = cli(&repo);
    git.stage_all().unwrap();
    assert_eq!(status_of(&repo).0.len(), 1);
    git.unstage_all().unwrap();
    assert_eq!(status_of(&repo), (vec![], vec![("a.txt".to_owned(), '?')]));
}

/// Archivo de 12 líneas con cambios separados en dos hunks.
fn two_hunks(repo: &TestRepo) {
    let base: String = (1..=12).map(|n| n.to_string() + "\n").collect();
    repo.commit("n.txt", &base, "Base");
    let changed = base
        .replacen("2\n", "dos\n", 1)
        .replacen("11\n", "once\nextra\n", 1);
    repo.write("n.txt", &changed);
}

#[test]
fn stage_a_hunk_and_single_lines() {
    let repo = TestRepo::new();
    two_hunks(&repo);
    let gix = reader(&repo);
    let git = cli(&repo);
    let diff = gix
        .wip_file_diff(Path::new("n.txt"), WipSide::Unstaged, 3)
        .unwrap();
    assert_eq!(diff.hunks.len(), 2);

    // Solo el primer hunk.
    git.apply_patch(&partial_patch(&diff, 0, None, false).unwrap(), true, false)
        .unwrap();
    let staged = repo.git(&["diff", "--cached", "-U0"]);
    assert!(staged.contains("-2\n+dos"), "{staged}");
    assert!(!staged.contains("once"));

    // Del segundo hunk solo la línea «extra».
    let diff = gix
        .wip_file_diff(Path::new("n.txt"), WipSide::Unstaged, 3)
        .unwrap();
    let hunk = &diff.hunks[0];
    let extra = hunk.lines.iter().position(|l| l.text == "extra").unwrap();
    git.apply_patch(
        &partial_patch(&diff, 0, Some(&[extra]), false).unwrap(),
        true,
        false,
    )
    .unwrap();
    let staged = repo.git(&["diff", "--cached", "-U0"]);
    assert!(staged.contains("+extra"), "{staged}");
    assert!(!staged.contains("+once"));

    // Sacar del índice el primer hunk deja solo «extra» preparado.
    let staged_diff = gix
        .wip_file_diff(Path::new("n.txt"), WipSide::Staged, 3)
        .unwrap();
    git.apply_patch(
        &partial_patch(&staged_diff, 0, None, true).unwrap(),
        true,
        true,
    )
    .unwrap();
    let staged = repo.git(&["diff", "--cached", "-U0"]);
    assert!(!staged.contains("dos"), "{staged}");
    assert!(staged.contains("+extra"));
    // El árbol de trabajo no se tocó.
    assert!(
        std::fs::read_to_string(repo.path().join("n.txt"))
            .unwrap()
            .contains("once\nextra")
    );
}

#[test]
fn discard_a_hunk_and_whole_files() {
    let repo = TestRepo::new();
    two_hunks(&repo);
    repo.write("nuevo.txt", "n\n");
    let gix = reader(&repo);
    let git = cli(&repo);
    let diff = gix
        .wip_file_diff(Path::new("n.txt"), WipSide::Unstaged, 3)
        .unwrap();
    git.apply_patch(&partial_patch(&diff, 1, None, true).unwrap(), false, true)
        .unwrap();
    let text = std::fs::read_to_string(repo.path().join("n.txt")).unwrap();
    assert!(text.contains("dos") && !text.contains("once"));

    git.discard(&[PathBuf::from("n.txt")], &[PathBuf::from("nuevo.txt")])
        .unwrap();
    assert_eq!(status_of(&repo), (vec![], vec![]));
}

#[test]
fn wip_diffs_of_new_deleted_and_conflicted_files() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.write("nuevo.txt", "hola\n");
    let gix = reader(&repo);
    let diff = gix
        .wip_file_diff(Path::new("nuevo.txt"), WipSide::Unstaged, 3)
        .unwrap();
    assert_eq!((diff.status, diff.additions()), (FileStatus::Untracked, 1));

    repo.git(&["rm", "-q", "a.txt"]);
    let diff = gix
        .wip_file_diff(Path::new("a.txt"), WipSide::Staged, 3)
        .unwrap();
    assert_eq!((diff.status, diff.deletions()), (FileStatus::Deleted, 1));

    // Conflicto: aparece solo como no preparado y con estado U.
    let repo = TestRepo::new();
    repo.commit("c.txt", "base\n", "Base");
    repo.branch("otra");
    repo.commit("c.txt", "nuestra\n", "Nuestra");
    repo.checkout("otra");
    repo.commit("c.txt", "suya\n", "Suya");
    repo.checkout("main");
    let _ = repo.git_output(&["merge", "otra"]);
    assert_eq!(status_of(&repo), (vec![], vec![("c.txt".to_owned(), 'U')]));
    let diff = reader(&repo)
        .wip_file_diff(Path::new("c.txt"), WipSide::Unstaged, 3)
        .unwrap();
    assert_eq!(diff.status, FileStatus::Conflicted);
    assert!(diff.to_patch().contains("+<<<<<<<"));
}

#[test]
fn branches_tags_and_names() {
    let repo = TestRepo::new();
    let base = repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);
    git.create_branch("feature/uno", "HEAD", true).unwrap();
    assert_eq!(repo.current_branch(), "feature/uno");
    git.rename_branch("feature/uno", "feature/dos").unwrap();
    git.checkout("main", false, LocalChanges::Keep).unwrap();
    git.delete_branch("feature/dos", false).unwrap();
    assert!(repo.git(&["branch", "--list", "feature/*"]).is_empty());

    assert!(git.check_branch_name("-x").is_err());
    assert!(git.check_branch_name("con espacio").is_err());
    assert!(git.create_branch("a..b", "HEAD", false).is_err());

    git.create_tag("v1", "HEAD", None).unwrap();
    git.create_tag("v2", "HEAD", Some("Versión 2")).unwrap();
    assert_eq!(repo.git(&["cat-file", "-t", "v2"]).trim(), "tag");
    git.delete_tag("v1").unwrap();
    assert_eq!(repo.git(&["tag"]).trim(), "v2");

    // Separar HEAD en un commit.
    git.checkout(&base, true, LocalChanges::Keep).unwrap();
    assert_eq!(git.symbolic_head(), None);
}

#[test]
fn checkout_with_local_changes_strategies() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.branch("otra");
    repo.checkout("otra");
    repo.commit("a.txt", "otra\n", "Cambia en otra");
    repo.checkout("main");
    repo.write("a.txt", "local\n");
    let git = cli(&repo);

    // Git se niega a pisar los cambios.
    assert!(git.checkout("otra", false, LocalChanges::Keep).is_err());
    // Descartar los pierde y cambia.
    git.checkout("otra", false, LocalChanges::Discard).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "otra\n"
    );

    // Con stash se guardan y se vuelven a aplicar si no chocan.
    repo.write("b.txt", "nuevo\n");
    git.checkout("main", false, LocalChanges::Stash).unwrap();
    assert_eq!(repo.current_branch(), "main");
    assert!(repo.path().join("b.txt").exists());
}

#[test]
fn stash_push_apply_pop_rename_and_drop() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);
    assert!(!git.stash_push(Some("nada"), true, &[]).unwrap());

    repo.write("a.txt", "uno\n");
    repo.write("n.txt", "n\n");
    assert!(git.stash_push(Some("primero"), true, &[]).unwrap());
    assert_eq!(status_of(&repo), (vec![], vec![]));
    git.stash_apply(0).unwrap();
    assert_eq!(status_of(&repo).1.len(), 2);
    git.discard(&[PathBuf::from("a.txt")], &[PathBuf::from("n.txt")])
        .unwrap();

    git.stash_rename(0, "renombrado").unwrap();
    assert!(repo.git(&["stash", "list"]).contains("renombrado"));
    git.stash_pop(0).unwrap();
    assert!(repo.git(&["stash", "list"]).is_empty());

    // Stash parcial por ruta.
    assert!(
        git.stash_push(None, false, &[PathBuf::from("a.txt")])
            .unwrap()
    );
    assert_eq!(status_of(&repo).1, [("n.txt".to_owned(), '?')]);
    git.stash_drop(0).unwrap();
}

#[test]
fn fetch_pull_and_push_with_a_local_remote() {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    let git = cli(&repo);
    let cancel = AtomicBool::new(false);
    let mut stages = Vec::new();
    git.push(
        &PushOptions {
            remote: "origin".into(),
            branch: "main".into(),
            set_upstream: true,
            ..PushOptions::default()
        },
        &cancel,
        &mut |p| stages.push(p.stage),
    )
    .unwrap();
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "main@{upstream}"])
            .trim(),
        "origin/main"
    );

    // Otro clon publica un commit; aquí llega con fetch y pull.
    let other = tempfile::tempdir().unwrap();
    let clone = other.path().join("clon");
    std::process::Command::new("git")
        .args([
            "clone",
            "-q",
            remote.path().to_str().unwrap(),
            clone.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    let other_git = repo
        .isolated_env()
        .into_iter()
        .fold(GitCli::new(&clone), |git, (k, v)| git.with_env(k, v));
    std::fs::write(clone.join("b.txt"), "b\n").unwrap();
    other_git.stage_all().unwrap();
    other_git
        .commit(&CommitOptions {
            message: "Desde el clon".into(),
            ..CommitOptions::default()
        })
        .unwrap();
    other_git
        .push(
            &PushOptions {
                remote: "origin".into(),
                branch: "main".into(),
                ..PushOptions::default()
            },
            &cancel,
            &mut no_progress,
        )
        .unwrap();

    git.fetch(Some("origin"), true, &cancel, &mut no_progress)
        .unwrap();
    assert_eq!(
        repo.git(&["rev-list", "--count", "main..origin/main"])
            .trim(),
        "1"
    );
    git.pull(PullMode::FastForwardOnly, &cancel, &mut no_progress)
        .unwrap();
    assert!(repo.path().join("b.txt").exists());

    // Borrar la rama del remoto.
    git.create_branch("tmp", "HEAD", false).unwrap();
    git.push(
        &PushOptions {
            remote: "origin".into(),
            branch: "tmp".into(),
            ..PushOptions::default()
        },
        &cancel,
        &mut no_progress,
    )
    .unwrap();
    git.delete_remote_branch("origin", "tmp", &cancel, &mut no_progress)
        .unwrap();
    assert!(!remote.git(&["branch"]).contains("tmp"));
}

#[test]
fn cancelled_operations_report_it() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["remote", "add", "origin", "/ruta/que/no/existe"]);
    let cancel = AtomicBool::new(true);
    let err = cli(&repo)
        .fetch(Some("origin"), false, &cancel, &mut no_progress)
        .unwrap_err();
    assert!(matches!(
        err,
        GitError::Cancelled | GitError::Command { .. }
    ));
}

#[test]
fn reset_and_update_ref_for_undo() {
    let repo = TestRepo::new();
    let first: freekraken_git::Oid = repo.commit("a.txt", "a\n", "Uno").parse().unwrap();
    let second: freekraken_git::Oid = repo.commit("a.txt", "b\n", "Dos").parse().unwrap();
    let git = cli(&repo);
    git.reset(ResetMode::Soft, first).unwrap();
    assert_eq!(git.head(), Some(first));
    assert_eq!(status_of(&repo).0, [("a.txt".to_owned(), 'M')]);
    // update-ref con valor anterior equivocado falla.
    assert!(
        git.update_ref("refs/heads/main", Some(second), Some(second))
            .is_err()
    );
    git.update_ref("refs/heads/main", Some(second), Some(first))
        .unwrap();
    assert_eq!(git.head(), Some(second));
    assert_eq!(git.symbolic_head().as_deref(), Some("refs/heads/main"));
}

#[test]
fn undo_and_redo_restore_refs_and_head() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);

    // Commit: deshacer deja los cambios preparados; rehacer lo recupera.
    let before = git.ref_state().unwrap();
    repo.write("a.txt", "b\n");
    git.stage_all().unwrap();
    git.commit(&CommitOptions {
        message: "Cambio".into(),
        ..CommitOptions::default()
    })
    .unwrap();
    let after = git.ref_state().unwrap();
    assert_eq!(before.changes(&after).len(), 1);
    git.restore_refs(&after, &before).unwrap();
    assert_eq!(git.ref_state().unwrap(), before);
    assert_eq!(status_of(&repo).0, [("a.txt".to_owned(), 'M')]);
    git.restore_refs(&before, &after).unwrap();
    assert_eq!(git.ref_state().unwrap(), after);

    // Crear rama y cambiar a ella: deshacer vuelve a main y la borra.
    let before = after;
    git.create_branch("nueva", "HEAD", true).unwrap();
    let after = git.ref_state().unwrap();
    git.restore_refs(&after, &before).unwrap();
    assert_eq!(repo.current_branch(), "main");
    assert!(repo.git(&["branch", "--list", "nueva"]).is_empty());

    // Renombrar la rama actual y deshacerlo.
    git.rename_branch("main", "principal").unwrap();
    let renamed = git.ref_state().unwrap();
    git.restore_refs(&renamed, &before).unwrap();
    assert_eq!(repo.current_branch(), "main");

    // Si el repo cambió entretanto, no se toca nada.
    repo.commit("a.txt", "c\n", "Otro");
    assert!(git.restore_refs(&renamed, &before).is_err());
}

#[test]
fn checkout_remote_branch_tracks_it() {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["push", "-q", "origin", "main:feature"]);
    repo.git(&["fetch", "-q", "origin"]);
    cli(&repo)
        .checkout_remote("origin/feature", LocalChanges::Keep)
        .unwrap();
    assert_eq!(repo.current_branch(), "feature");
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "feature@{upstream}"]),
        "origin/feature"
    );
}

#[test]
fn ignore_appends_once_and_untracks() {
    let repo = TestRepo::new();
    repo.commit("a.log", "a\n", "Base");
    repo.write("b.log", "b\n");
    let git = cli(&repo);
    git.ignore("*.log", &[PathBuf::from("a.log")]).unwrap();
    git.ignore("*.log", &[]).unwrap();
    let ignore = std::fs::read_to_string(repo.path().join(".gitignore")).unwrap();
    assert_eq!(ignore, "*.log\n");
    let (staged, unstaged) = status_of(&repo);
    assert_eq!(staged, [("a.log".to_owned(), 'D')]);
    assert_eq!(unstaged, [(".gitignore".to_owned(), '?')]);
}

#[test]
fn commit_template_skips_comments() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    std::fs::write(
        repo.path().join(".plantilla"),
        "Resumen\n\n# Explica el porqué\nCuerpo\n",
    )
    .unwrap();
    repo.git(&["config", "commit.template", ".plantilla"]);
    let git = cli(&repo);
    assert_eq!(git.commit_template().as_deref(), Some("Resumen\n\nCuerpo"));
}
