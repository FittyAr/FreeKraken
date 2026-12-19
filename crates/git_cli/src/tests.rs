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

/// Un archivo en ANSI de Windows se ve con sus acentos y una línea suelta
/// se prepara con los bytes del archivo (no en UTF-8).
#[test]
fn legacy_encoded_files_show_and_stage_their_own_bytes() {
    let repo = TestRepo::new();
    let file = repo.path().join("ansi.txt");
    std::fs::write(&file, b"Descripci\xf3n\r\nl\xednea dos\r\n").unwrap();
    repo.git(&["add", "ansi.txt"]);
    repo.git(&["commit", "-q", "-m", "ANSI"]);
    std::fs::write(
        &file,
        b"Descripci\xf3n del a\xf1o\r\nl\xednea dos\r\ncanci\xf3n nueva\r\n",
    )
    .unwrap();
    let gix = reader(&repo);
    let git = cli(&repo);
    let diff = gix
        .wip_file_diff(Path::new("ansi.txt"), WipSide::Unstaged, 3)
        .unwrap();
    assert_eq!(
        diff.encoding.map(freekraken_git::TextEncoding::name),
        Some("windows-1252")
    );
    let texts: Vec<&str> = diff.hunks[0]
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect();
    assert!(texts.contains(&"Descripción del año"), "{texts:?}");
    let new_line = diff.hunks[0]
        .lines
        .iter()
        .position(|l| l.text == "canción nueva")
        .unwrap();
    git.apply_patch(
        &partial_patch(&diff, 0, Some(&[new_line]), false).unwrap(),
        true,
        false,
    )
    .unwrap();
    let staged = std::process::Command::new("git")
        .args(["show", ":ansi.txt"])
        .current_dir(repo.path())
        .output()
        .unwrap()
        .stdout;
    assert_eq!(
        staged,
        b"Descripci\xf3n\r\nl\xednea dos\r\ncanci\xf3n nueva\r\n"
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

    // Con stash se quedan guardados en la rama que se deja (STASH-04)…
    repo.write("b.txt", "nuevo\n");
    git.checkout("main", false, LocalChanges::Stash).unwrap();
    assert_eq!(repo.current_branch(), "main");
    assert!(!repo.path().join("b.txt").exists());
    assert_eq!(git.branch_stash("otra"), Some(0));
    assert_eq!(git.branch_stash("main"), None);

    // …y vuelven al regresar a ella con el árbol limpio.
    git.checkout("otra", false, LocalChanges::Keep).unwrap();
    assert!(repo.path().join("b.txt").exists());
    assert_eq!(git.branch_stash("otra"), None);

    // Con cambios en el árbol al llegar, el stash se queda para después.
    git.checkout("main", false, LocalChanges::Stash).unwrap();
    repo.write("c.txt", "en main\n");
    git.checkout("otra", false, LocalChanges::Keep).unwrap();
    assert_eq!(git.branch_stash("otra"), Some(0));
    assert!(!repo.path().join("b.txt").exists());
}

#[test]
fn checking_out_a_remote_branch_can_stash_the_changes() {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["push", "-q", "origin", "main:tema"]);
    repo.git(&["fetch", "-q", "origin"]);
    repo.write("a.txt", "local\n");
    let git = cli(&repo);
    git.checkout_remote("origin/tema", LocalChanges::Stash)
        .unwrap();
    assert_eq!(repo.current_branch(), "tema");
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a\n"
    );
    assert_eq!(git.branch_stash("main"), Some(0));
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
    // Conserva la rama en la que se guardó.
    assert!(repo.git(&["stash", "list"]).contains("On main: renombrado"));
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
    repo.commit("sub/c.log", "c\n", "Otro");
    repo.write("b.log", "b\n");
    let git = cli(&repo);
    git.ignore("*.log", true).unwrap();
    git.ignore("*.log", false).unwrap();
    let ignore = std::fs::read_to_string(repo.path().join(".gitignore")).unwrap();
    assert_eq!(ignore, "*.log\n");
    let (staged, unstaged) = status_of(&repo);
    assert_eq!(
        staged,
        [("a.log".to_owned(), 'D'), ("sub/c.log".to_owned(), 'D')]
    );
    assert_eq!(unstaged, [(".gitignore".to_owned(), '?')]);
    assert!(repo.path().join("sub/c.log").exists());
}

#[test]
fn the_last_commits_move_onto_another_branch() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["branch", "otra"]);
    let left: freekraken_git::Oid = repo.commit("b.txt", "b\n", "Se queda").parse().unwrap();
    repo.commit("c.txt", "c\n", "Se lleva 1");
    repo.commit("d.txt", "d\n", "Se lleva 2");
    cli(&repo).rebase_from("otra", left).unwrap();
    assert_eq!(
        repo.git(&["log", "--format=%s"]).trim(),
        "Se lleva 2\nSe lleva 1\nBase"
    );
}

#[test]
fn several_files_are_restored_and_removed() {
    let repo = TestRepo::new();
    let old: freekraken_git::Oid = repo.commit("a.txt", "uno\n", "Base").parse().unwrap();
    repo.commit("a.txt", "dos\n", "Cambio");
    repo.commit("b.txt", "nuevo\n", "Añade b");
    cli(&repo)
        .restore_files(old, &[PathBuf::from("a.txt"), PathBuf::from("b.txt")])
        .unwrap();
    let text = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
    assert_eq!(text, "uno\n");
    assert!(!repo.path().join("b.txt").exists());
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

/// Dos ramas que tocan la misma línea de `a.txt`.
fn diverged(repo: &TestRepo) {
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "nuestro\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "suyo\n", "Tema");
    repo.commit("b.txt", "b\n", "Tema 2");
    repo.checkout("main");
}

#[test]
fn predicts_and_resolves_merge_conflicts() {
    use crate::{ConflictSide, MergeMode, Sequence};
    let repo = TestRepo::new();
    diverged(&repo);
    let git = cli(&repo);
    assert_eq!(
        git.predict_conflicts("main", "tema").unwrap(),
        [PathBuf::from("a.txt")]
    );
    assert!(git.predict_conflicts("main", "main").unwrap().is_empty());

    let err = git.merge("tema", MergeMode::Default, None).unwrap_err();
    assert!(matches!(err, GitError::Command { .. }));
    let text = git
        .conflict_text(Path::new("a.txt"), ["nuestro", "base", "suyo"])
        .unwrap();
    assert_eq!(
        text,
        "<<<<<<< nuestro\nnuestro\n||||||| base\nbase\n=======\nsuyo\n>>>>>>> suyo\n"
    );
    let versions = git.conflict_versions(Path::new("a.txt"));
    assert_eq!(versions.base.as_deref(), Some("base\n"));
    assert_eq!(versions.ours.as_deref(), Some("nuestro\n"));
    assert_eq!(versions.theirs.as_deref(), Some("suyo\n"));

    git.resolve_with(&[PathBuf::from("a.txt")], ConflictSide::Theirs)
        .unwrap();
    git.sequence_continue(Sequence::Merge).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "suyo\n"
    );
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "HEAD"]), "1");
}

#[test]
fn merge_abort_and_squash() {
    use crate::{MergeMode, Sequence};
    let repo = TestRepo::new();
    diverged(&repo);
    let git = cli(&repo);
    let head = repo.head();
    git.merge("tema", MergeMode::NoFastForward, None)
        .unwrap_err();
    git.sequence_abort(Sequence::Merge).unwrap();
    assert_eq!(repo.head(), head);
    assert!(git.sequence_skip(Sequence::Merge).is_err());

    // Squash de una rama sin conflictos: deja los cambios en el índice.
    repo.branch("limpia");
    repo.checkout("limpia");
    repo.commit("c.txt", "c\n", "C");
    repo.checkout("main");
    git.merge("limpia", MergeMode::Squash, None).unwrap();
    assert_eq!(repo.head(), head);
    let (staged, _) = status_of(&repo);
    assert_eq!(staged, [("c.txt".to_owned(), 'A')]);
}

#[test]
fn rebase_cherry_pick_and_revert() {
    use crate::Sequence;
    let repo = TestRepo::new();
    diverged(&repo);
    let git = cli(&repo);
    let tema2 = repo
        .git(&["rev-parse", "tema"])
        .trim()
        .parse::<freekraken_git::Oid>()
        .unwrap();

    git.cherry_pick(&[tema2]).unwrap();
    assert!(repo.path().join("b.txt").exists());
    git.revert(
        repo.head().trim().parse::<freekraken_git::Oid>().unwrap(),
        None,
    )
    .unwrap();
    assert!(!repo.path().join("b.txt").exists());

    // Rebase con conflicto: se salta el commit en conflicto; «Tema 2» ya
    // está arriba (cherry-pick) y git lo omite.
    git.rebase("main", Some("tema")).unwrap_err();
    let state = freekraken_git::InProgress::detect(&git.git_dir().unwrap()).unwrap();
    assert_eq!(state.kind, freekraken_git::InProgressKind::Rebase);
    assert_eq!(state.branch.as_deref(), Some("tema"));
    assert_eq!(state.step, Some((1, 1)));
    git.sequence_skip(Sequence::Rebase).unwrap();
    assert_eq!(
        repo.git(&["log", "--format=%s", "-3"]),
        "Revert \"Tema 2\"\nTema 2\nMain"
    );
}

#[test]
fn interactive_rebase_follows_the_todo() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let one = repo.commit("b.txt", "b\n", "Uno");
    let two = repo.commit("c.txt", "c\n", "Dos");
    let three = repo.commit("d.txt", "d\n", "Tres");
    // Un cambio sin commitear no impide el rebase y sigue ahí al terminar.
    repo.write("a.txt", "a editado\n");
    let git = cli(&repo);
    let step = |action, commit: &str, message: Option<&str>| crate::RebaseStep {
        action,
        commit: commit.parse().unwrap(),
        message: message.map(str::to_owned),
    };
    let steps = [
        step(
            crate::RebaseAction::Reword,
            &three,
            Some("Tres nuevo\n\nCuerpo"),
        ),
        step(crate::RebaseAction::Pick, &one, None),
        step(crate::RebaseAction::Fixup, &two, None),
    ];
    git.rebase_interactive("HEAD~3", &steps).unwrap();
    assert_eq!(
        repo.git(&["log", "--format=%s", "-3"]),
        "Uno\nTres nuevo\nBase"
    );
    assert_eq!(repo.git(&["log", "--format=%b", "-1", "HEAD~1"]), "Cuerpo");
    assert!(repo.path().join("c.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a editado\n"
    );
    assert!(
        !git.git_dir()
            .unwrap()
            .join("freekraken-rebase-todo")
            .exists()
    );
}

#[test]
fn interactive_rebase_stops_to_edit_and_continues() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let one = repo.commit("b.txt", "b\n", "Uno");
    let two = repo.commit("c.txt", "c\n", "Dos");
    let git = cli(&repo);
    let step = |action, commit: &str| crate::RebaseStep {
        action,
        commit: commit.parse().unwrap(),
        message: None,
    };
    let steps = [
        step(crate::RebaseAction::Edit, &one),
        step(crate::RebaseAction::Pick, &two),
    ];
    git.rebase_interactive("HEAD~2", &steps).unwrap();
    // Se detiene en «Uno» sin conflictos, listo para cambiarlo.
    let state = freekraken_git::InProgress::detect(&git.git_dir().unwrap()).unwrap();
    assert_eq!(state.kind, freekraken_git::InProgressKind::Rebase);
    assert!(state.editing);
    assert_eq!(state.subject.as_deref(), Some("Uno"));
    assert_eq!(repo.git(&["log", "--format=%s", "-1"]), "Uno");

    // Lo cambiado (también un archivo nuevo) se junta con «Uno».
    repo.write("b.txt", "b editado\n");
    repo.write("nuevo.txt", "nuevo\n");
    git.continue_edit().unwrap();
    assert_eq!(
        freekraken_git::InProgress::detect(&git.git_dir().unwrap()),
        None
    );
    assert_eq!(repo.git(&["log", "--format=%s", "-3"]), "Dos\nUno\nBase");
    assert_eq!(
        repo.git(&["show", "--name-only", "--format=", "HEAD~1"]),
        "b.txt\nnuevo.txt"
    );
    assert_eq!(repo.git(&["show", "HEAD~1:b.txt"]), "b editado");
}

#[test]
fn restore_patches_and_signatures() {
    let repo = TestRepo::new();
    let base = repo.commit("a.txt", "a\n", "Base");
    let second = repo.commit("a.txt", "a2\n", "Cambio");
    let git = cli(&repo);
    let base = base.trim().parse::<freekraken_git::Oid>().unwrap();
    let second = second.trim().parse::<freekraken_git::Oid>().unwrap();

    git.restore_files(base, &[PathBuf::from("a.txt")]).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a\n"
    );
    repo.git(&["checkout", "HEAD", "--", "a.txt"]);

    let patch = git.create_patch(second).unwrap();
    assert!(patch.contains("Subject: [PATCH] Cambio"));
    repo.git(&["reset", "--hard", "HEAD~1"]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cambio.patch");
    std::fs::write(&file, &patch).unwrap();
    git.apply_patch_file(&file, true).unwrap();
    assert_eq!(repo.git(&["log", "--format=%s", "-1"]), "Cambio");

    // Sin `am`, el parche solo toca el árbol de trabajo: no crea commits.
    repo.git(&["reset", "--hard", "HEAD~1"]);
    git.apply_patch_file(&file, false).unwrap();
    assert_eq!(repo.git(&["log", "--format=%s", "-1"]), "Base");
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a2\n"
    );

    let signature = git.signature(second).unwrap();
    assert!(!signature.is_signed());
    assert!(!signature.is_good());
}

#[test]
fn clone_init_and_worktrees() {
    let source = TestRepo::new();
    source.commit("a.txt", "a\n", "Base");
    source.commit("b.txt", "b\n", "Dos");
    let base = cli(&source);
    let dir = tempfile::tempdir().unwrap();

    let dest = dir.path().join("clon");
    crate::clone(
        &crate::CloneOptions {
            url: source.path().display().to_string(),
            dest: dest.clone(),
            depth: Some(1),
            ..crate::CloneOptions::default()
        },
        &base,
        &AtomicBool::new(false),
        &mut no_progress,
    )
    .unwrap();
    assert!(dest.join("b.txt").exists());

    // Con una URL `file://` la profundidad se respeta: el clon queda
    // superficial hasta completar la historia.
    let shallow = dir.path().join("superficial");
    crate::clone(
        &crate::CloneOptions {
            url: format!("file://{}", source.path().display()),
            dest: shallow.clone(),
            depth: Some(1),
            ..crate::CloneOptions::default()
        },
        &base,
        &AtomicBool::new(false),
        &mut no_progress,
    )
    .unwrap();
    let shallow = base.at(shallow);
    assert!(shallow.is_shallow().unwrap());
    shallow
        .unshallow(&AtomicBool::new(false), &mut no_progress)
        .unwrap();
    assert!(!shallow.is_shallow().unwrap());
    assert!(!base.is_shallow().unwrap());

    // Clonado con sparse checkout: solo la raíz y las carpetas pedidas.
    source.commit("docs/d.md", "d\n", "Docs");
    source.commit("src/s.rs", "s\n", "Src");
    let sparse = dir.path().join("parcial");
    crate::clone(
        &crate::CloneOptions {
            url: source.path().display().to_string(),
            dest: sparse.clone(),
            sparse: Some(vec!["docs".into()]),
            extra_args: vec!["--no-tags".into()],
            ..crate::CloneOptions::default()
        },
        &base,
        &AtomicBool::new(false),
        &mut no_progress,
    )
    .unwrap();
    assert!(sparse.join("a.txt").exists());
    assert!(sparse.join("docs/d.md").exists());
    assert!(!sparse.join("src/s.rs").exists());
    assert_eq!(
        base.at(sparse.clone()).sparse_checkout().unwrap(),
        Some(vec!["docs".into()])
    );

    let empty = dir.path().join("nuevo");
    crate::init(&empty, Some("principal"), &base).unwrap();
    assert!(empty.join(".git").is_dir());

    let tree = dir.path().join("arbol");
    base.worktree_add(&tree, "trabajo", true).unwrap();
    assert!(tree.join("a.txt").exists());
    assert_eq!(source.git(&["branch", "--list", "trabajo"]), "+ trabajo");
    base.worktree_remove(&tree, false).unwrap();
    assert!(!tree.exists());
}

#[test]
fn remotes_are_added_and_pull_refs_fetched() {
    let source = TestRepo::new();
    source.commit("a.txt", "a\n", "Base");
    source.branch("pr-tema");
    source.checkout("pr-tema");
    let head = source.commit("b.txt", "b\n", "PR");
    source.checkout("main");
    // El proveedor publica la rama del PR como refs/pull/1/head.
    source.git(&["update-ref", "refs/pull/1/head", &head]);

    let repo = TestRepo::new();
    repo.commit("x.txt", "x\n", "Local");
    let git = cli(&repo);
    git.remote_add("origin", source.path().to_str().unwrap())
        .unwrap();
    assert!(git.remote_add("--malo", "x").is_err());
    git.fetch_refspec(
        "origin",
        "+refs/pull/1/head:refs/heads/pr/1",
        &AtomicBool::new(false),
        &mut no_progress,
    )
    .unwrap();
    assert_eq!(repo.git(&["rev-parse", "pr/1"]), head);
}

#[test]
fn gone_branches_are_pruned_only_when_merged() {
    let source = TestRepo::new();
    source.commit("a.txt", "a\n", "Base");
    source.branch("hecha");
    source.branch("suelta");
    source.checkout("suelta");
    source.commit("b.txt", "b\n", "Sin fusionar");
    source.checkout("main");

    let dir = tempfile::tempdir().unwrap();
    let clone = dir.path().join("clon");
    let env = source.isolated_env();
    let git_in = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    };
    git_in(&["clone", "-q", source.path().to_str().unwrap(), "clon"]);
    let clone_dir = clone.to_str().unwrap();
    for branch in ["hecha", "suelta"] {
        git_in(&[
            "-C",
            clone_dir,
            "branch",
            "--track",
            branch,
            &format!("origin/{branch}"),
        ]);
    }
    git_in(&["-C", clone_dir, "branch", "--track", "viva", "origin/main"]);
    source.git(&["branch", "-D", "hecha", "suelta"]);
    git_in(&["-C", clone_dir, "fetch", "-q", "--prune"]);

    let git = env
        .into_iter()
        .fold(GitCli::new(&clone), |git, (k, v)| git.with_env(k, v));
    let out = git.prune_gone_branches(&|_| false).unwrap();
    assert_eq!(out.stdout, "hecha");
    let left = std::process::Command::new("git")
        .args(["-C", clone_dir, "branch", "--format=%(refname:short)"])
        .output()
        .unwrap();
    let left = String::from_utf8(left.stdout).unwrap();
    let mut left: Vec<&str> = left.lines().collect();
    left.sort_unstable();
    assert_eq!(left, ["main", "suelta", "viva"]);
}

#[test]
fn forks_become_origin_and_the_original_upstream() {
    let repo = TestRepo::new();
    repo.commit("x.txt", "x\n", "Local");
    let git = cli(&repo);
    git.remote_add("origin", "https://example.com/original.git")
        .unwrap();
    git.use_fork("https://example.com/fork.git").unwrap();
    assert_eq!(
        repo.git(&["remote", "get-url", "upstream"]),
        "https://example.com/original.git"
    );
    assert_eq!(
        repo.git(&["remote", "get-url", "origin"]),
        "https://example.com/fork.git"
    );
    assert!(git.use_fork("--malo").is_err());
}

#[test]
fn reports_the_git_version_without_the_prefix() {
    let repo = TestRepo::new();
    let version = cli(&repo).version().expect("git está instalado");
    assert!(!version.starts_with("git"), "{version}");
    assert!(
        version.starts_with(|c: char| c.is_ascii_digit()),
        "{version}"
    );
}

/// Ejecutor con una configuración global propia (en un archivo temporal).
fn cli_with_global(repo: &TestRepo) -> (GitCli, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("gitconfig");
    std::fs::write(&global, "").unwrap();
    (cli(repo).with_env("GIT_CONFIG_GLOBAL", &global), dir)
}

#[test]
fn credential_helper_follows_url_sections() {
    let repo = TestRepo::new();
    let (git, _dir) = cli_with_global(&repo);
    assert_eq!(git.credential_helper("https://git.test"), None);
    repo.git(&["config", "credential.https://git.test.helper", "store"]);
    assert_eq!(
        git.credential_helper("https://git.test").as_deref(),
        Some("store")
    );
    assert_eq!(git.credential_helper("https://otro.test"), None);
    // Un valor vacío anula los helpers anteriores.
    repo.git(&["config", "--add", "credential.https://git.test.helper", ""]);
    assert_eq!(git.credential_helper("https://git.test"), None);
}

#[test]
fn custom_ca_and_unverified_servers_are_configured() {
    use crate::ConfigScope;

    let repo = TestRepo::new();
    let (git, dir) = cli_with_global(&repo);
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, "-----BEGIN CERTIFICATE-----\n").unwrap();

    assert!(
        git.set_ssl_ca_info(ConfigScope::Repo, Some(&dir.path().join("no-existe.pem")))
            .is_err()
    );
    git.set_ssl_ca_info(ConfigScope::Repo, Some(&ca)).unwrap();
    git.set_ssl_ca_info(ConfigScope::Global, Some(&ca)).unwrap();
    let ca_text = ca.display().to_string();
    assert_eq!(
        git.ssl_ca_info(ConfigScope::Repo).as_deref(),
        Some(ca_text.as_str())
    );
    assert_eq!(
        repo.git(&["config", "--local", "--get", "http.sslCAInfo"]),
        ca_text
    );
    git.set_ssl_ca_info(ConfigScope::Repo, None).unwrap();
    // Quitar lo que no está tampoco falla.
    git.set_ssl_ca_info(ConfigScope::Repo, None).unwrap();
    assert_eq!(git.ssl_ca_info(ConfigScope::Repo), None);
    assert_eq!(
        git.ssl_ca_info(ConfigScope::Global).as_deref(),
        Some(ca_text.as_str())
    );

    assert!(git.unverified_servers().is_empty());
    git.set_server_verification("https://git.casa.test:8443/", false)
        .unwrap();
    git.set_server_verification("https://otro.test/", false)
        .unwrap();
    assert_eq!(
        git.unverified_servers(),
        ["https://git.casa.test:8443/", "https://otro.test/"]
    );
    git.set_server_verification("https://otro.test/", true)
        .unwrap();
    assert_eq!(git.unverified_servers(), ["https://git.casa.test:8443/"]);
}

#[test]
fn per_command_config_is_passed_with_dash_c() {
    let repo = TestRepo::new();
    let git = cli(&repo)
        .with_config("http.https://git.test/.sslVerify", "true")
        .with_config("http.https://git.test/.sslVerify", "false");
    let out = git
        .run(
            &[
                "config",
                "--get-urlmatch",
                "http.sslVerify",
                "https://git.test/x",
            ],
            None,
        )
        .unwrap();
    assert_eq!(out.stdout.trim(), "false");
}

#[test]
fn binary_conflicts_are_detected_and_resolved_with_one_side() {
    use crate::{ConflictSide, MergeMode, Sequence};
    use freekraken_git::ConflictKind;
    let repo = TestRepo::new();
    repo.binary_conflict("logo.png");
    let git = cli(&repo);
    assert!(git.merge("tema", MergeMode::Default, None).is_err());
    let info = git.conflict_info(Path::new("logo.png")).unwrap();
    assert_eq!(info.kind, ConflictKind::Binary);
    assert_eq!(info.ours.as_ref().and_then(|s| s.size), Some(12));
    assert_eq!(info.theirs.as_ref().and_then(|s| s.size), Some(10));

    // Cada versión se puede sacar a un archivo para abrirla.
    let out = repo.path().join("suyo.png");
    git.write_blob(info.theirs.unwrap().oid, &out).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"\x89PNG\0suyo!");
    std::fs::remove_file(out).unwrap();

    git.resolve_with(&[PathBuf::from("logo.png")], ConflictSide::Theirs)
        .unwrap();
    assert!(!git.has_conflicts().unwrap());
    git.sequence_continue(Sequence::Merge).unwrap();
    assert_eq!(
        std::fs::read(repo.path().join("logo.png")).unwrap(),
        b"\x89PNG\0suyo!"
    );
}

#[test]
fn submodule_conflicts_show_both_commits_and_take_one() {
    use crate::{ConflictSide, MergeMode, Sequence};
    use freekraken_git::ConflictKind;
    let repo = TestRepo::new();
    repo.commit("README.md", "hola\n", "Inicio");
    let [base, ours, theirs] = repo.submodule_conflict("sub");
    let git = cli(&repo);
    assert!(git.merge("tema", MergeMode::Default, None).is_err());
    assert!(git.has_conflicts().unwrap());
    let info = git.conflict_info(Path::new("sub")).unwrap();
    assert_eq!(info.kind, ConflictKind::Submodule);
    let sha = |s: &Option<freekraken_git::ConflictStage>| s.as_ref().unwrap().oid.to_string();
    assert_eq!(sha(&info.base), base);
    assert_eq!(sha(&info.ours), ours);
    assert_eq!(sha(&info.theirs), theirs);
    assert_eq!(
        info.theirs.as_ref().unwrap().summary.as_deref(),
        Some("Sub suyo")
    );

    git.resolve_with(&[PathBuf::from("sub")], ConflictSide::Theirs)
        .unwrap();
    assert!(!git.has_conflicts().unwrap());
    git.sequence_continue(Sequence::Merge).unwrap();
    assert_eq!(repo.git(&["rev-parse", "HEAD:sub"]), theirs);
}

#[test]
fn delete_modify_conflicts_are_their_own_kind() {
    use crate::MergeMode;
    use freekraken_git::ConflictKind;
    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.git(&["rm", "-q", "a.txt"]);
    repo.commit_staged("Borra");
    repo.checkout("tema");
    repo.commit("a.txt", "cambio\n", "Cambia");
    repo.checkout("main");
    let git = cli(&repo);
    assert!(git.merge("tema", MergeMode::Default, None).is_err());
    let info = git.conflict_info(Path::new("a.txt")).unwrap();
    assert_eq!(info.kind, ConflictKind::Deleted);
    assert!(info.ours.is_none() && info.theirs.is_some());
}

#[test]
fn staged_changes_are_split_into_several_commits_without_touching_the_rest() {
    use crate::{CommitGroup, check_groups};

    let repo = TestRepo::new();
    repo.write("a.txt", "a1\n");
    repo.write("b.txt", "b1\n");
    repo.write("c.txt", "c1\n");
    repo.git(&["add", "."]);
    repo.commit_staged("Inicial");
    let base = repo.head();

    // a.txt: una parte preparada y otra no; b.txt cambiado; c.txt borrado;
    // d.txt nuevo; e.txt sin preparar.
    repo.write("a.txt", "a2\n");
    repo.git(&["add", "a.txt"]);
    repo.write("a.txt", "a3 sin preparar\n");
    repo.write("b.txt", "b2\n");
    repo.git(&["rm", "-q", "c.txt"]);
    repo.write("d.txt", "d1\n");
    repo.git(&["add", "b.txt", "d.txt"]);
    repo.write("e.txt", "e1\n");

    let git = cli(&repo);
    let staged = git.staged_files().unwrap();
    assert_eq!(staged.len(), 4);
    let groups = vec![
        CommitGroup {
            message: "Cambia a y borra c".into(),
            paths: vec!["a.txt".into(), "c.txt".into()],
            hunks: Vec::new(),
        },
        CommitGroup {
            message: "Cambia b y añade d".into(),
            paths: vec!["b.txt".into(), "d.txt".into()],
            hunks: Vec::new(),
        },
    ];
    assert_eq!(check_groups(&groups, &staged), Ok(()));
    let created = git
        .commit_staged_in_groups(&groups, &CommitOptions::default())
        .unwrap();
    assert_eq!(created.len(), 2);

    let files = |range: &str| {
        repo.git(&["diff", "--name-status", "--no-renames", range])
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(files(&format!("{base}..HEAD~1")), ["M\ta.txt", "D\tc.txt"]);
    assert_eq!(files("HEAD~1..HEAD"), ["M\tb.txt", "A\td.txt"]);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]),
        "Cambia b y añade d"
    );
    assert_eq!(repo.git(&["show", "HEAD~1:a.txt"]), "a2");

    // Nada queda preparado y lo no preparado sigue igual.
    assert!(git.staged_paths().unwrap().is_empty());
    let (staged, unstaged) = status_of(&repo);
    assert!(staged.is_empty(), "{staged:?}");
    assert_eq!(
        unstaged,
        [("a.txt".to_owned(), 'M'), ("e.txt".to_owned(), '?')]
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a3 sin preparar\n"
    );

    // Una propuesta que no cubre lo preparado no se aplica.
    repo.write("b.txt", "b3\n");
    repo.git(&["add", "b.txt"]);
    let head = repo.head();
    assert!(
        git.commit_staged_in_groups(
            &[CommitGroup {
                message: "x".into(),
                paths: vec!["otro.txt".into()],
                hunks: Vec::new(),
            }],
            &CommitOptions::default()
        )
        .is_err()
    );
    assert_eq!(repo.head(), head);
}

#[test]
fn safe_directory_is_added_to_the_global_config() {
    let repo = TestRepo::new();
    let (git, dir) = cli_with_global(&repo);
    let other = dir.path().join("de-otro");
    git.add_safe_directory(&other).unwrap();
    git.add_safe_directory(repo.path()).unwrap();
    let config = std::fs::read_to_string(dir.path().join("gitconfig")).unwrap();
    let value = |path: &Path| crate::ops::safe_directory_value(path);
    // Se añade sin pisar las anteriores.
    assert!(config.contains(&value(&other)), "{config}");
    assert!(config.contains(&value(repo.path())), "{config}");
}

/// De punta a punta (REPO-02): git se niega a operar en una carpeta de otro
/// dueño (`GIT_TEST_ASSUME_DIFFERENT_OWNER` lo simula sin cambiar de
/// usuario), el error se reconoce y, tras añadirla a `safe.directory` en la
/// configuración global, la misma operación funciona.
#[test]
fn a_repo_of_another_owner_is_detected_and_trusted_end_to_end() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let (git, dir) = cli_with_global(&repo);
    let git = git.with_env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1");

    let err = git.create_branch("tema", "HEAD", false).unwrap_err();
    let flagged = crate::dubious_ownership(&err.to_string())
        .unwrap_or_else(|| panic!("no se reconoció el error: {err}"));
    // En Windows git da la ruta con «/» y el nombre largo: se compara el final.
    let name = repo
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        flagged
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .ends_with(&name),
        "{flagged:?}"
    );

    git.add_safe_directory(&flagged).unwrap();
    let config = std::fs::read_to_string(dir.path().join("gitconfig")).unwrap();
    assert!(config.contains("safe"), "{config}");
    git.create_branch("tema", "HEAD", false).unwrap();
    assert!(repo.git(&["branch", "--list", "tema"]).contains("tema"));
}

// ── Fase 2: avance rápido, remotos, stash parcial y tags ──────────────────

/// Repo con un remoto bare y `main` y `tema` publicadas y seguidas.
fn repo_with_remote() -> (TestRepo, TestRepo) {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    repo.git(&["branch", "tema"]);
    repo.git(&["push", "-q", "-u", "origin", "tema"]);
    (repo, remote)
}

/// Otro clon que sube un commit a `branch`.
fn push_from_elsewhere(remote: &TestRepo, branch: &str, file: &str) {
    let other = tempfile::tempdir().unwrap();
    let path = other.path().join("otro");
    let run = |args: &[&str], dir: &Path| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .envs(remote.isolated_env())
            .env("GIT_AUTHOR_NAME", "Otra")
            .env("GIT_AUTHOR_EMAIL", "otra@example.com")
            .env("GIT_COMMITTER_NAME", "Otra")
            .env("GIT_COMMITTER_EMAIL", "otra@example.com")
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    run(
        &[
            "clone",
            "-q",
            remote.path().to_str().unwrap(),
            path.to_str().unwrap(),
        ],
        other.path(),
    );
    run(&["switch", "-q", branch], &path);
    std::fs::write(path.join(file), "remoto\n").unwrap();
    run(&["add", file], &path);
    run(&["commit", "-q", "-m", "Desde otro clon"], &path);
    run(&["push", "-q", "origin", branch], &path);
}

#[test]
fn fast_forward_other_branch_without_checkout() {
    let (repo, remote) = repo_with_remote();
    push_from_elsewhere(&remote, "tema", "t.txt");
    repo.git(&["fetch", "-q", "origin"]);
    let git = cli(&repo);

    assert!(git.fast_forward_branch("tema", "origin/tema").unwrap());
    assert_eq!(
        repo.git(&["rev-parse", "tema"]),
        repo.git(&["rev-parse", "origin/tema"])
    );
    assert_eq!(repo.current_branch(), "main");
    // Ya está al día.
    assert!(!git.fast_forward_branch("tema", "origin/tema").unwrap());
    // Divergida: no se toca.
    repo.commit("b.txt", "b\n", "Local en main");
    assert!(git.fast_forward_branch("main", "tema").is_err());
}

#[test]
fn fetch_fast_forwards_tracking_branches() {
    let (repo, remote) = repo_with_remote();
    push_from_elsewhere(&remote, "tema", "t.txt");
    push_from_elsewhere(&remote, "main", "m.txt");
    repo.git(&["fetch", "-q", "origin"]);
    let git = cli(&repo);

    // Sin la actual: solo `tema`.
    let moved = git.fast_forward_tracking(false).unwrap();
    assert_eq!(
        moved,
        [crate::FastForwarded {
            branch: "tema".into(),
            upstream: "origin/tema".into(),
        }]
    );
    assert!(!repo.path().join("m.txt").exists());

    // Con la actual, avanza también el árbol.
    let moved = git.fast_forward_tracking(true).unwrap();
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].branch, "main");
    assert!(repo.path().join("m.txt").exists());
}

#[test]
fn remotes_can_be_renamed_repointed_and_removed() {
    let (repo, remote) = repo_with_remote();
    let git = cli(&repo);
    git.remote_rename("origin", "arriba").unwrap();
    assert_eq!(repo.git(&["remote"]), "arriba");
    // El upstream sigue al remoto renombrado.
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "main@{upstream}"]),
        "arriba/main"
    );
    let other = TestRepo::bare();
    git.remote_set_url("arriba", other.path().to_str().unwrap())
        .unwrap();
    assert_eq!(
        repo.git(&["remote", "get-url", "arriba"]),
        other.path().to_str().unwrap()
    );
    assert!(git.remote_set_url("arriba", "--upload-pack=x").is_err());
    git.remote_remove("arriba").unwrap();
    assert_eq!(repo.git(&["remote"]), "");
    assert!(git.remote_remove("-x").is_err());
    drop(remote);
}

#[test]
fn stash_only_what_is_staged() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b.txt", "b\n", "Otro");
    let git = cli(&repo);
    assert!(!git.stash_staged(Some("nada")).unwrap());

    repo.write("a.txt", "a cambiado\n");
    repo.write("b.txt", "b cambiado\n");
    repo.git(&["add", "a.txt"]);
    assert!(git.stash_staged(Some("solo a")).unwrap());
    // `a` quedó en el stash; `b` sigue en el árbol.
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("b.txt")).unwrap(),
        "b cambiado\n"
    );
    assert!(repo.git(&["stash", "list"]).contains("solo a"));
}

#[test]
fn apply_single_files_from_a_stash() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b.txt", "uno\ndos\ntres\n", "Otro");
    repo.write("a.txt", "a en stash\n");
    repo.write("b.txt", "uno\ndos\ntres\ncuatro\n");
    repo.write("nuevo.txt", "nuevo\n");
    let git = cli(&repo);
    assert!(git.stash_push(Some("varios"), true, &[]).unwrap());

    // Un cambio local en otra línea de `b` se conserva.
    repo.write("b.txt", "UNO\ndos\ntres\n");
    git.stash_apply_paths(0, &[PathBuf::from("b.txt"), PathBuf::from("nuevo.txt")])
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("b.txt")).unwrap(),
        "UNO\ndos\ntres\ncuatro\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("nuevo.txt")).unwrap(),
        "nuevo\n"
    );
    // `a` no se tocó y el stash sigue ahí, sin nada preparado.
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a\n"
    );
    assert!(repo.git(&["stash", "list"]).contains("varios"));
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");

    // Si el cambio local choca con el del stash, el archivo no se toca.
    repo.write("a.txt", "a local\n");
    assert!(git.stash_apply_paths(0, &[PathBuf::from("a.txt")]).is_err());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "a local\n"
    );
}

#[test]
fn a_lightweight_tag_can_be_annotated() {
    let repo = TestRepo::new();
    let first = repo.commit("a.txt", "a\n", "Base");
    repo.commit("a.txt", "b\n", "Otro");
    repo.git(&["tag", "v1", &first]);
    let git = cli(&repo);
    git.annotate_tag("v1", "Primera versión").unwrap();
    assert_eq!(repo.git(&["cat-file", "-t", "v1"]), "tag");
    assert_eq!(repo.git(&["rev-parse", "v1^{commit}"]), first);
    assert_eq!(
        repo.git(&["tag", "-l", "--format=%(contents:subject)", "v1"]),
        "Primera versión"
    );
}

#[test]
fn a_leftover_lock_file_is_found_in_the_error() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let lock = repo.path().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    repo.write("a.txt", "b\n");
    let git = cli(&repo);
    let err = git
        .stage(&[PathBuf::from("a.txt")])
        .unwrap_err()
        .to_string();
    // Canonicalizadas: en macOS el temporal está bajo un enlace
    // (`/var` → `/private/var`) y git da la ruta real.
    let canonical = |path: PathBuf| path.canonicalize().unwrap();
    assert_eq!(
        crate::stale_lock_file(&err).map(canonical),
        Some(canonical(lock.clone()))
    );
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(crate::stale_lock_file(&err), None);
    git.stage(&[PathBuf::from("a.txt")]).unwrap();
}

#[test]
fn large_files_skip_the_ones_tracked_by_lfs() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write(
        ".gitattributes",
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    repo.write("grande.dat", &"x".repeat(64));
    repo.write("grande.bin", &"x".repeat(64));
    repo.write("chico.dat", "x");
    let git = cli(&repo);
    let paths = ["grande.dat", "grande.bin", "chico.dat", "no-existe.dat"].map(PathBuf::from);
    assert_eq!(
        git.large_files(&paths, 32),
        vec![(PathBuf::from("grande.dat"), 64)]
    );
}

#[test]
fn leftover_conflict_markers_are_found_in_staged_and_unstaged_files() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b c.txt", "b\n", "Otro");
    let git = cli(&repo);
    assert!(git.conflict_markers(true).unwrap().is_empty());
    let marked = "<<<<<<< HEAD\nuno\n=======\ndos\n>>>>>>> tema\n";
    repo.write("a.txt", marked);
    repo.write("b c.txt", "b \n");
    assert_eq!(
        git.conflict_markers(false).unwrap(),
        [PathBuf::from("a.txt")]
    );
    assert!(git.conflict_markers(true).unwrap().is_empty());
    repo.git(&["add", "-A"]);
    assert_eq!(
        git.conflict_markers(true).unwrap(),
        [PathBuf::from("a.txt")]
    );
}

#[test]
fn marker_lines_are_parsed_without_whitespace_warnings() {
    let text = "a.txt:1: leftover conflict marker\na.txt:3: leftover conflict marker\nb.txt:2: trailing whitespace.\n+b \ndir/c:d.txt:9: leftover conflict marker\n";
    assert_eq!(
        crate::advanced::leftover_markers(text),
        [PathBuf::from("a.txt"), PathBuf::from("dir/c:d.txt")]
    );
}

#[test]
fn the_merge_message_is_offered_and_can_be_changed() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "main\n", "En main");
    repo.checkout("tema");
    repo.commit("a.txt", "tema\n", "En tema");
    repo.checkout("main");
    let git = cli(&repo);
    assert_eq!(git.pending_merge_message(), None);
    assert!(git.merge("tema", crate::MergeMode::Default, None).is_err());
    let proposed = git.pending_merge_message().unwrap();
    assert!(proposed.starts_with("Merge branch 'tema'"), "{proposed}");
    assert!(!proposed.contains('#'));
    git.resolve_with(&["a.txt".into()], crate::ConflictSide::Ours)
        .unwrap();
    git.continue_merge_with("Fusiona tema a mano\n\nCon cuerpo")
        .unwrap();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%B"]),
        "Fusiona tema a mano\n\nCon cuerpo"
    );
    assert_eq!(git.pending_merge_message(), None);

    // Un squash deja su mensaje en SQUASH_MSG.
    repo.checkout("tema");
    repo.commit("b.txt", "b\n", "Otro de tema");
    repo.checkout("main");
    git.merge("tema", crate::MergeMode::Squash, None).unwrap();
    assert!(
        git.pending_merge_message()
            .unwrap()
            .contains("Otro de tema")
    );
}

#[test]
fn staged_hunks_of_one_file_go_to_different_commits() {
    use crate::{CommitGroup, HunkRef};

    let repo = TestRepo::new();
    let lines: Vec<String> = (1..=30).map(|n| n.to_string()).collect();
    repo.write("f.txt", &(lines.join("\n") + "\n"));
    repo.write("g.txt", "g1\n");
    repo.git(&["add", "."]);
    repo.commit_staged("Inicial");

    // Tres bloques en f.txt (el primero añade líneas) y g.txt entero; un
    // cambio sin preparar en f.txt que no debe moverse.
    let mut changed = lines.clone();
    changed[2] = "tres\nmás\nmás".into();
    changed[14] = "quince".into();
    changed[27] = "veintiocho".into();
    repo.write("f.txt", &(changed.join("\n") + "\n"));
    repo.write("g.txt", "g2\n");
    repo.git(&["add", "f.txt", "g.txt"]);
    let staged_f = repo.git(&["show", ":f.txt"]);
    changed[0] = "uno sin preparar".into();
    repo.write("f.txt", &(changed.join("\n") + "\n"));

    let git = cli(&repo);
    let files = git.staged_files().unwrap();
    let f = files
        .iter()
        .find(|f| f.path.as_os_str() == "f.txt")
        .unwrap();
    assert_eq!(f.hunks.len(), 3);
    assert!(f.splittable);
    let hunk = |index| HunkRef {
        path: "f.txt".into(),
        index,
    };
    let groups = vec![
        CommitGroup {
            message: "Último bloque".into(),
            paths: Vec::new(),
            hunks: vec![hunk(2)],
        },
        CommitGroup {
            message: "Primero y g".into(),
            paths: vec!["g.txt".into()],
            hunks: vec![hunk(0)],
        },
        CommitGroup {
            message: "El del medio".into(),
            paths: Vec::new(),
            hunks: vec![hunk(1)],
        },
    ];
    git.commit_staged_in_groups(&groups, &CommitOptions::default())
        .unwrap();

    let show = |rev: &str| repo.git(&["show", &format!("{rev}:f.txt")]);
    let first = show("HEAD~2");
    assert!(first.contains("veintiocho") && !first.contains("tres") && !first.contains("quince"));
    let second = show("HEAD~1");
    assert!(second.contains("tres\nmás\nmás") && second.contains("veintiocho"));
    assert!(!second.contains("quince"));
    assert_eq!(repo.git(&["show", "HEAD~1:g.txt"]), "g2");
    // Al final, el archivo es justo lo que estaba preparado.
    assert_eq!(show("HEAD"), staged_f);
    assert!(git.staged_paths().unwrap().is_empty());
    let (_, unstaged) = status_of(&repo);
    assert_eq!(unstaged, [("f.txt".to_owned(), 'M')]);
    assert!(
        std::fs::read_to_string(repo.path().join("f.txt"))
            .unwrap()
            .starts_with("uno sin preparar\n")
    );
}

#[test]
fn gc_packs_the_loose_objects() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Primero");
    repo.commit("a.txt", "dos\n", "Segundo");
    let git = cli(&repo);
    let packs = |repo: &TestRepo| {
        std::fs::read_dir(repo.path().join(".git/objects/pack")).map_or(0, |dir| {
            dir.filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "pack"))
                .count()
        })
    };
    assert_eq!(packs(&repo), 0);
    git.gc(&AtomicBool::new(false), &mut no_progress).unwrap();
    assert_eq!(packs(&repo), 1);
    // Sigue siendo el mismo historial.
    assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]), "2");
}

#[test]
fn moved_worktrees_are_repaired_and_folders_go_to_the_trash() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);
    let dir = tempfile::tempdir().unwrap();
    let tree = dir.path().join("arbol");
    git.worktree_add(&tree, "trabajo", true).unwrap();

    // Se mueve el worktree: git ya no lo encuentra hasta repararlo.
    let moved = dir.path().join("movido");
    std::fs::rename(&tree, &moved).unwrap();
    git.worktree_repair(&[moved.as_path()]).unwrap();
    let list = repo.git(&["worktree", "list", "--porcelain"]);
    // En Windows git lista las rutas con «/» y con nombres largos (la carpeta
    // temporal puede llegar como `RUNNER~1`): basta con el final de la ruta.
    let tail = format!(
        "{}/movido",
        dir.path().file_name().unwrap().to_string_lossy()
    );
    assert!(
        list.lines()
            .any(|line| line.starts_with("worktree ") && line.ends_with(&tail)),
        "worktree list sin la carpeta nueva: {list}"
    );
    // Desde el worktree movido también funciona (sin rutas).
    git.at(moved.clone()).worktree_repair(&[]).unwrap();
    let branch = git
        .at(moved.clone())
        .run(&["rev-parse", "--abbrev-ref", "HEAD"], None)
        .unwrap();
    assert_eq!(branch.stdout.trim(), "trabajo");

    // Sin papelera (tests), la carpeta se borra.
    let other = TestRepo::new();
    other.commit("b.txt", "b\n", "Otro");
    let path = other.path().to_path_buf();
    git.move_to_trash(&path).unwrap();
    assert!(!path.exists());
}

#[test]
fn stashes_a_single_hunk() {
    let repo = TestRepo::new();
    let lines: String = (1..=20).fold(String::new(), |mut s, n| {
        s.push_str(&n.to_string());
        s.push('\n');
        s
    });
    repo.commit("n.txt", &lines, "Base");
    let changed: String = (1..=20)
        .map(|n| match n {
            2 => "dos\n".to_owned(),
            19 => "diecinueve\n".to_owned(),
            n => format!("{n}\n"),
        })
        .collect();
    repo.write("n.txt", &changed);
    let git = cli(&repo);
    let diff = reader(&repo)
        .wip_file_diff(Path::new("n.txt"), WipSide::Unstaged, 3)
        .unwrap();
    assert_eq!(diff.hunks.len(), 2);

    let patch = partial_patch(&diff, 1, None, false).unwrap();
    git.stash_patch(&patch, Some("solo el final")).unwrap();

    // El árbol conserva el primer bloque; el stash tiene el segundo.
    let now = std::fs::read_to_string(repo.path().join("n.txt")).unwrap();
    assert!(
        now.contains("dos\n") && !now.contains("diecinueve"),
        "{now}"
    );
    let list = repo.git(&["stash", "list", "--format=%gs"]);
    assert_eq!(
        list.trim(),
        format!("On {}: solo el final", repo.current_branch())
    );
    let stashed = repo.git(&["stash", "show", "-p", "stash@{0}"]);
    assert!(
        stashed.contains("+diecinueve") && !stashed.contains("+dos"),
        "{stashed}"
    );

    // Con el resto commiteado, al aplicarlo vuelve el bloque.
    repo.git(&["commit", "-qam", "Primer bloque"]);
    git.stash_pop(0).unwrap();
    let back = std::fs::read_to_string(repo.path().join("n.txt")).unwrap();
    assert_eq!(back, changed);
}

#[test]
fn rewords_head_without_the_staged_changes() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b.txt", "b\n", "Mensaje viejo");
    repo.write("c.txt", "c\n");
    repo.git(&["add", "c.txt"]);
    let git = cli(&repo);
    git.reword_head("Mensaje nuevo\n\nCon cuerpo", false)
        .unwrap();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%B"]).trim(),
        "Mensaje nuevo\n\nCon cuerpo"
    );
    // Lo preparado sigue preparado y fuera del commit.
    assert_eq!(
        repo.git(&["diff", "--cached", "--name-only"]).trim(),
        "c.txt"
    );
    assert_eq!(
        repo.git(&["show", "--name-only", "--format="]).trim(),
        "b.txt"
    );
}

#[test]
fn reports_line_ending_and_whitespace_changes() {
    let repo = TestRepo::new();
    repo.commit("crlf.txt", "a\nb\n", "Base");
    repo.commit("ws.txt", "x y\n", "Otro");
    repo.commit("real.txt", "q\n", "Más");
    repo.write("crlf.txt", "a\r\nb\r\n");
    repo.write("ws.txt", "x  y\n");
    repo.write("real.txt", "r\n");
    let report = cli(&repo).whitespace_report().unwrap();
    assert_eq!(report.line_endings, [PathBuf::from("crlf.txt")]);
    assert_eq!(report.whitespace, [PathBuf::from("ws.txt")]);
}

#[test]
fn lists_unpublished_commits() {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);
    // Sin remotos no hay nada «sin publicar».
    assert!(git.unpublished_commits(10).unwrap().is_empty());
    repo.git(&[
        "remote",
        "add",
        "origin",
        &remote.path().display().to_string(),
    ]);
    repo.git(&["push", "-q", "origin", "HEAD"]);
    let local = repo.commit("b.txt", "b\n", "Local");
    let unpublished = git.unpublished_commits(10).unwrap();
    assert_eq!(
        unpublished
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [local]
    );
}

#[cfg(unix)]
#[test]
fn detects_a_failing_pre_commit_hook() {
    use std::os::unix::fs::PermissionsExt as _;
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let hook = repo.path().join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        "#!/bin/sh\necho 'lint: falta un punto y coma' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    repo.write("b.txt", "b\n");
    repo.git(&["add", "b.txt"]);
    let git = cli(&repo);
    let err = git
        .commit(&CommitOptions {
            message: "Algo".into(),
            ..CommitOptions::default()
        })
        .unwrap_err()
        .to_string();
    let failure = git.hook_failure("commit", &err).unwrap();
    assert_eq!(failure.hook, "pre-commit");
    assert!(failure.output.contains("falta un punto y coma"), "{err}");
    assert!(git.hook_failure("commit", "fatal: otra cosa").is_none());
}

#[test]
fn checkout_reports_overwritten_changes() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.branch("otra");
    repo.commit("a.txt", "b\n", "Cambio");
    repo.write("a.txt", "local\n");
    let err = cli(&repo)
        .checkout("otra", false, LocalChanges::Keep)
        .unwrap_err()
        .to_string();
    assert_eq!(
        crate::local_changes_overwritten(&err),
        Some(vec![PathBuf::from("a.txt")])
    );
}

#[test]
fn sets_and_unsets_local_config() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);
    git.set_local_config(&[
        ("user.name".into(), Some("Ana".into())),
        ("core.hooksPath".into(), Some(".githooks".into())),
    ])
    .unwrap();
    assert_eq!(git.local_config_get("user.name").as_deref(), Some("Ana"));
    git.set_local_config(&[
        ("core.hooksPath".into(), None),
        ("user.email".into(), Some("  ".into())),
    ])
    .unwrap();
    assert_eq!(git.local_config_get("core.hooksPath"), None);
    assert_eq!(git.local_config_get("user.email"), None);
    assert!(
        git.set_local_config(&[("--add".into(), Some("x".into()))])
            .is_err()
    );
}

#[test]
fn summarizes_a_repo_for_the_manager() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("a.txt", "b\n");
    repo.write("nuevo.txt", "n\n");
    let summary = cli(&repo).repo_summary().unwrap();
    assert_eq!(summary.changed, 1);
    assert_eq!(summary.untracked, 1);
    assert_eq!(summary.total_changes(), 2);
    assert!(summary.branch.is_some());
    assert_eq!(summary.ahead_behind, None);
}
/// El mantenimiento programado se registra en la configuración global del
/// usuario aunque git tenga otra (la de un perfil). El programador del
/// sistema se sustituye por `true` con la variable de test de git.
#[test]
fn maintenance_can_be_scheduled_and_unregistered() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let profile = repo.path().join("perfil.gitconfig");
    std::fs::write(&profile, "").unwrap();
    let git = cli(&repo)
        .without_env("GIT_CONFIG_GLOBAL")
        .with_env("GIT_CONFIG_GLOBAL", &profile)
        .with_env(
            "GIT_TEST_MAINT_SCHEDULER",
            "crontab:true,systemd-timer:true,launchctl:true,schtasks:true",
        );
    assert!(!git.maintenance_scheduled());
    git.schedule_maintenance(true).unwrap();
    assert!(git.maintenance_scheduled());
    // Quedó en la global del usuario (HOME), no en la del perfil.
    assert_eq!(std::fs::read_to_string(&profile).unwrap(), "");
    let global = std::fs::read_to_string(repo.path().join(".gitconfig")).unwrap();
    assert!(global.contains("[maintenance]"), "{global}");
    git.schedule_maintenance(false).unwrap();
    assert!(!git.maintenance_scheduled());
}

#[test]
fn files_are_created_and_deleted_inside_the_repo_only() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let git = cli(&repo);
    let created = git.create_file(Path::new("docs/nuevo.md")).unwrap();
    assert_eq!(created, repo.path().join("docs/nuevo.md"));
    assert_eq!(std::fs::read_to_string(&created).unwrap(), "");
    // Ya existe, o se sale del repo: no.
    assert!(git.create_file(Path::new("docs/nuevo.md")).is_err());
    assert!(git.create_file(Path::new("../fuera.txt")).is_err());
    assert!(git.create_file(Path::new(".git/config")).is_err());
    assert!(git.delete_file(Path::new("../a.txt")).is_err());
    assert!(git.delete_file(Path::new("docs")).is_err());

    git.delete_file(Path::new("a.txt")).unwrap();
    assert!(!repo.path().join("a.txt").exists());
    let (_, unstaged) = status_of(&repo);
    assert!(
        unstaged.contains(&("a.txt".to_owned(), 'D')),
        "{unstaged:?}"
    );
}

// ── Cuarta tanda de la Fase 2 ─────────────────────────────────────────────

/// TAG-02: los tags del remoto se leen con `ls-remote`, sin preguntar.
#[test]
fn remote_tags_lists_only_what_was_pushed() {
    let (repo, _remote) = repo_with_remote();
    let git = cli(&repo);
    repo.git(&["tag", "v1"]);
    repo.git(&["tag", "-a", "v2", "-m", "Anotado"]);
    repo.git(&["push", "-q", "origin", "v1", "v2"]);
    repo.git(&["tag", "v3"]);
    let tags = git
        .remote_tags("origin", std::time::Duration::from_secs(30))
        .unwrap();
    assert_eq!(
        tags.into_iter().collect::<Vec<_>>(),
        ["v1".to_owned(), "v2".to_owned()]
    );
    assert!(
        git.remote_tags("no-existe", std::time::Duration::from_secs(30))
            .is_err()
    );
}

/// ERR-01: los errores de papelera y de git ausente se reconocen.
#[test]
fn trash_and_missing_git_errors_are_recognised() {
    let missing = GitCli::new(std::env::temp_dir())
        .with_program("freekraken-no-existe-este-git")
        .run(&["--version"], None)
        .unwrap_err();
    assert!(crate::git_not_found(&missing.to_string()));
    assert!(!crate::git_not_found("fatal: not a git repository"));
    assert!(!crate::trash_failed(&missing));
}
#[test]
fn commit_only_some_paths_keeps_the_rest_staged() {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.commit("b.txt", "b\n", "B");
    repo.write("a.txt", "a2\n");
    repo.write("b.txt", "b2\n");
    repo.git(&["add", "b.txt"]);
    let git = cli(&repo);
    git.commit_paths(
        &CommitOptions {
            message: "Aplica sugerencias".into(),
            ..CommitOptions::default()
        },
        &[PathBuf::from("a.txt")],
    )
    .unwrap();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]).trim(),
        "Aplica sugerencias"
    );
    assert_eq!(
        repo.git(&["show", "--name-only", "--format=", "HEAD"])
            .trim(),
        "a.txt"
    );
    // b.txt sigue preparado.
    assert_eq!(
        repo.git(&["diff", "--cached", "--name-only"]).trim(),
        "b.txt"
    );
    assert!(git.commit_paths(&CommitOptions::default(), &[]).is_err());
}

#[test]
fn rebasing_a_stack_moves_every_branch_and_pushes_them() {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("base.txt", "base\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["branch", "uno"]);
    repo.checkout("uno");
    repo.commit("uno.txt", "1\n", "Uno");
    repo.git(&["branch", "dos"]);
    repo.checkout("dos");
    repo.commit("dos.txt", "2\n", "Dos");
    repo.git(&["push", "-q", "origin", "main", "uno", "dos"]);
    // main avanza: la pila queda atrás.
    repo.checkout("main");
    repo.commit("main.txt", "m\n", "Main");
    let git = cli(&repo);
    let cancel = AtomicBool::new(false);
    let branches = ["uno".to_owned(), "dos".to_owned()];
    git.rebase_stack(
        "main",
        "dos",
        &[],
        Some(("origin", &branches)),
        &cancel,
        &mut no_progress,
    )
    .unwrap();
    let main = repo.git(&["rev-parse", "main"]);
    assert_eq!(repo.git(&["rev-parse", "uno~1"]), main);
    assert_eq!(
        repo.git(&["rev-parse", "dos~1"]),
        repo.git(&["rev-parse", "uno"])
    );
    // Las ramas del remoto son las nuevas.
    let remote_uno = std::process::Command::new("git")
        .args(["rev-parse", "uno"])
        .current_dir(remote.path())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&remote_uno.stdout).trim(),
        repo.git(&["rev-parse", "uno"]).trim()
    );
    assert!(
        git.rebase_stack("main", "-x", &[], None, &cancel, &mut no_progress)
            .is_err()
    );
}

#[test]
fn rebasing_a_forked_stack_moves_every_top_and_fetches_missing_branches() {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("base.txt", "base\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    // uno ← dos ← tres y, también sobre dos, otra.
    repo.git(&["checkout", "-q", "-b", "uno"]);
    repo.commit("uno.txt", "1\n", "Uno");
    repo.git(&["checkout", "-q", "-b", "dos"]);
    repo.commit("dos.txt", "2\n", "Dos");
    repo.git(&["checkout", "-q", "-b", "tres"]);
    repo.commit("tres.txt", "3\n", "Tres");
    repo.git(&["checkout", "-q", "-b", "otra", "dos"]);
    repo.commit("otra.txt", "o\n", "Otra");
    repo.git(&["push", "-q", "origin", "main", "uno", "dos", "tres", "otra"]);
    // `otra` solo está en el remoto.
    repo.checkout("main");
    repo.git(&["branch", "-D", "otra"]);
    repo.git(&["fetch", "-q", "origin"]);
    repo.commit("main.txt", "m\n", "Main");
    let git = cli(&repo);
    let cancel = AtomicBool::new(false);
    let branches = ["uno", "dos", "tres", "otra"].map(str::to_owned);
    git.rebase_stack(
        "main",
        "tres",
        &[("otra".to_owned(), "dos".to_owned())],
        Some(("origin", &branches)),
        &cancel,
        &mut no_progress,
    )
    .unwrap();
    let rev = |r: &str| repo.git(&["rev-parse", r]);
    assert_eq!(rev("uno~1"), rev("main"));
    assert_eq!(rev("tres~1"), rev("dos"));
    // `otra` sale de la nueva `dos`, sin repetir sus commits.
    assert_eq!(rev("otra~1"), rev("dos"));
    assert_eq!(repo.git(&["rev-list", "--count", "main..otra"]).trim(), "3");
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "otra@{upstream}"])
            .trim(),
        "origin/otra"
    );
    // Una rama que no está en ningún sitio es un error.
    let missing = ["nada".to_owned()];
    assert!(
        git.rebase_stack(
            "main",
            "tres",
            &[],
            Some(("origin", &missing)),
            &cancel,
            &mut no_progress
        )
        .is_err()
    );
}

#[test]
fn signing_is_configured_per_scope() {
    use crate::{SigningConfig, SigningFormat, SigningScope};
    let repo = TestRepo::new();
    let (git, _dir) = cli_with_global(&repo);
    let config = SigningConfig {
        format: Some(SigningFormat::Ssh),
        key: Some("/claves/id.pub".into()),
        sign_commits: Some(true),
        sign_tags: Some(false),
        program: Some("/opt/firma".into()),
        allowed_signers: Some("/claves/firmantes".into()),
    };
    git.set_signing_config(SigningScope::Global, &config)
        .unwrap();
    assert_eq!(git.signing_config(SigningScope::Global), config);
    assert_eq!(
        git.config_get("gpg.ssh.program").as_deref(),
        Some("/opt/firma")
    );
    assert_eq!(
        git.signing_config(SigningScope::Local),
        SigningConfig::default()
    );
    // Sin valor se quita, aunque no estuviera.
    git.set_signing_config(SigningScope::Global, &SigningConfig::default())
        .unwrap();
    git.set_signing_config(SigningScope::Global, &SigningConfig::default())
        .unwrap();
    assert_eq!(git.config_get("commit.gpgsign"), None);
}

#[test]
fn an_account_identity_applies_to_its_remotes_only() {
    use crate::{AccountIdentity, remote_patterns};
    let repo = TestRepo::new();
    let (git, dir) = cli_with_global(&repo);
    git.global_config_set("user.name", "General").unwrap();
    git.global_config_set("user.email", "general@example.com")
        .unwrap();
    for key in ["user.name", "user.email"] {
        let _ = git.run(&["config", "--local", "--unset-all", key], None);
    }
    let file = dir.path().join("identidades").join("trabajo.gitconfig");
    let identity = AccountIdentity {
        name: "Trabajo".into(),
        email: "ana@empresa.example".into(),
    };
    let patterns = remote_patterns("git.empresa.example", None);
    git.set_account_identity(&file, &patterns, Some(&identity))
        .unwrap();
    assert_eq!(git.account_identity(&file), Some(identity.clone()));
    assert_eq!(git.config_get("user.name").as_deref(), Some("General"));
    for url in [
        "https://git.empresa.example/equipo/app.git",
        "git@git.empresa.example:equipo/app.git",
    ] {
        let _ = git.run(&["remote", "remove", "origin"], None);
        git.run(&["remote", "add", "origin", url], None).unwrap();
        assert_eq!(
            git.config_get("user.name").as_deref(),
            Some("Trabajo"),
            "{url}"
        );
    }
    // Guardar otra vez no repite los `includeIf`, y quitarla los borra.
    git.set_account_identity(&file, &patterns, Some(&identity))
        .unwrap();
    let includes = || {
        git.run_code(&["config", "--global", "--get-regexp", "^includeif"])
            .unwrap()
            .1
            .stdout
            .lines()
            .count()
    };
    assert_eq!(includes(), patterns.len());
    // Solo el email: el nombre vuelve a ser el global.
    let only_email = AccountIdentity {
        name: String::new(),
        ..identity
    };
    git.set_account_identity(&file, &patterns, Some(&only_email))
        .unwrap();
    assert_eq!(git.config_get("user.name").as_deref(), Some("General"));
    assert_eq!(
        git.config_get("user.email").as_deref(),
        Some("ana@empresa.example")
    );
    git.set_account_identity(&file, &patterns, None).unwrap();
    assert_eq!(includes(), 0);
    assert!(!file.exists());
    assert_eq!(git.config_get("user.name").as_deref(), Some("General"));
}
