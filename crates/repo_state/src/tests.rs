#![allow(clippy::unwrap_used, reason = "tests")]

use std::sync::Arc;

use freekraken_git::FileStatus;
use freekraken_git_gix::GixRepo;
use freekraken_test_support::TestRepo;
use gpui::{AppContext as _, Entity, TestAppContext};
use pretty_assertions::assert_eq;

use crate::{CommitOptions, Operation, Repository};

fn open(cx: &mut TestAppContext, repo: &TestRepo) -> Entity<Repository> {
    let reader = Arc::new(GixRepo::discover(repo.path()).unwrap());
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

fn unstaged(cx: &mut TestAppContext, repo: &Entity<Repository>) -> Vec<(String, FileStatus)> {
    repo.read_with(cx, |r, _| {
        r.snapshot()
            .unwrap()
            .working
            .unstaged
            .iter()
            .map(|f| (f.path.display().to_string(), f.status))
            .collect()
    })
}

#[gpui::test]
fn operations_run_in_order_and_reload(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea a");
    repo.write("a.txt", "dos\n");
    repo.write("b.txt", "nuevo\n");
    let entity = open(cx, &repo);
    assert_eq!(
        unstaged(cx, &entity),
        vec![
            ("a.txt".into(), FileStatus::Modified),
            ("b.txt".into(), FileStatus::Untracked)
        ]
    );

    entity.update(cx, |r, cx| {
        r.run(Operation::StageAll, cx);
        r.run(
            Operation::Commit(CommitOptions {
                message: "Segundo".into(),
                ..CommitOptions::default()
            }),
            cx,
        );
        assert!(r.running().is_some());
        assert_eq!(r.queued(), 1);
    });
    cx.run_until_parked();

    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Segundo");
    assert_eq!(unstaged(cx, &entity), vec![]);
    entity.read_with(cx, |r, _| {
        assert!(r.running().is_none());
        let outcome = r.last_outcome().unwrap();
        assert_eq!(outcome.kind, "commit");
        assert!(outcome.result.is_ok());
        assert_eq!(
            r.undo_label(),
            Some(Operation::Commit(CommitOptions::default()).label().as_str())
        );
    });
}

#[gpui::test]
fn undo_and_redo_move_refs_back_and_forth(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    let first = repo.commit("a.txt", "uno\n", "Crea a");
    let entity = open(cx, &repo);

    entity.update(cx, |r, cx| {
        r.run(
            Operation::CreateBranch {
                name: "tema".into(),
                start: "HEAD".into(),
                checkout: true,
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(repo.current_branch(), "tema");

    repo.write("a.txt", "dos\n");
    entity.update(cx, |r, cx| {
        r.run(Operation::StageAll, cx);
        r.run(
            Operation::Commit(CommitOptions {
                message: "En tema".into(),
                ..CommitOptions::default()
            }),
            cx,
        );
    });
    cx.run_until_parked();
    let second = repo.head();
    assert_ne!(second, first);

    // Deshacer el commit deja la rama en el commit anterior (reset suave).
    entity.update(cx, Repository::undo);
    cx.run_until_parked();
    assert_eq!(repo.head(), first);
    assert_eq!(repo.current_branch(), "tema");
    entity.read_with(cx, |r, _| assert!(r.redo_label().is_some()));

    // Deshacer la creación vuelve a la rama original y borra «tema».
    entity.update(cx, Repository::undo);
    cx.run_until_parked();
    assert_ne!(repo.current_branch(), "tema");
    assert_eq!(repo.git(&["branch", "--list", "tema"]), "");

    // Rehacer las dos.
    entity.update(cx, |r, cx| {
        r.redo(cx);
    });
    cx.run_until_parked();
    entity.update(cx, Repository::redo);
    cx.run_until_parked();
    assert_eq!(repo.current_branch(), "tema");
    assert_eq!(repo.head(), second);
    entity.read_with(cx, |r, _| assert!(r.redo_label().is_none()));
}

#[gpui::test]
fn discards_and_dropped_stashes_can_be_undone(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea a");
    repo.write("a.txt", "guardado\n");
    repo.git(&["stash", "push", "-q", "-m", "mío"]);
    repo.write("a.txt", "dos\n");
    repo.write("b.txt", "nuevo\n");
    let entity = open(cx, &repo);
    let before = unstaged(cx, &entity);

    entity.update(cx, |r, cx| {
        r.run(Operation::StashDrop(0), cx);
        r.run(
            Operation::Discard {
                tracked: vec!["a.txt".into()],
                untracked: vec!["b.txt".into()],
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(unstaged(cx, &entity), vec![]);
    assert_eq!(repo.git(&["stash", "list"]), "");

    entity.update(cx, Repository::undo);
    cx.run_until_parked();
    assert_eq!(unstaged(cx, &entity), before);
    let text = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
    assert_eq!(text, "dos\n");

    entity.update(cx, Repository::undo);
    cx.run_until_parked();
    assert!(repo.git(&["stash", "list"]).contains("mío"));

    entity.update(cx, Repository::redo);
    cx.run_until_parked();
    entity.update(cx, Repository::redo);
    cx.run_until_parked();
    assert_eq!(unstaged(cx, &entity), vec![]);
    assert_eq!(repo.git(&["stash", "list"]), "");
}

#[gpui::test]
fn removing_a_worktree_can_delete_its_published_branch(cx: &mut TestAppContext) {
    let remote = tempfile::tempdir().unwrap();
    let url = remote.path().display().to_string();
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea a");
    repo.git(&["init", "-q", "--bare", &url]);
    repo.git(&["remote", "add", "origin", &url]);
    let trees = tempfile::tempdir().unwrap();
    let path = trees.path().join("tema");
    let dir = path.display().to_string();
    repo.git(&["worktree", "add", "-q", "-b", "tema", &dir]);
    repo.git(&[
        "-C",
        &dir,
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "Solo aquí",
    ]);
    repo.git(&["push", "-q", "-u", "origin", "tema"]);
    let entity = open(cx, &repo);
    let operation = Operation::RemoveWorktreeAndBranch {
        path: path.clone(),
        branch: "tema".into(),
        remote: Some(("origin".into(), "tema".into())),
    };

    // Publicada pero sin fusionar: borrar las dos perdería el commit.
    entity.update(cx, |r, cx| r.run(operation.clone(), cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert!(r.last_outcome().unwrap().result.is_err());
    });
    assert!(path.exists());

    repo.git(&["merge", "-q", "tema"]);
    entity.update(cx, |r, cx| r.run(operation, cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert!(r.last_outcome().unwrap().result.is_ok());
    });
    assert!(!path.exists());
    assert_eq!(repo.git(&["branch", "--list", "tema"]), "");
    assert_eq!(repo.git(&["ls-remote", "--heads", "origin"]), "");
}

#[gpui::test]
fn failures_are_reported_and_do_not_block_the_queue(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea a");
    let entity = open(cx, &repo);
    entity.update(cx, |r, cx| {
        r.run(
            Operation::DeleteBranch {
                name: "no-existe".into(),
                force: false,
            },
            cx,
        );
        r.run(
            Operation::CreateTag {
                name: "v1".into(),
                target: "HEAD".into(),
                message: None,
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(repo.git(&["tag", "--list"]), "v1");
    entity.read_with(cx, |r, _| {
        assert_eq!(r.last_outcome().unwrap().kind, "create_tag");
    });
}

#[gpui::test]
fn merge_conflicts_stop_and_continue(cx: &mut TestAppContext) {
    use crate::{ConflictSide, InProgressKind, MergeMode, Sequence};
    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "nuestro\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "suyo\n", "Tema");
    repo.checkout("main");
    let before = repo.head();
    let entity = open(cx, &repo);

    entity.update(cx, |r, cx| {
        r.run(
            Operation::Merge {
                target: "tema".into(),
                mode: MergeMode::Default,
            },
            cx,
        );
    });
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        let outcome = r.last_outcome().unwrap();
        assert!(outcome.result.is_err());
        assert!(outcome.stopped);
        let state = r.snapshot().unwrap().in_progress.clone().unwrap();
        assert_eq!(state.kind, InProgressKind::Merge);
    });

    entity.update(cx, |r, cx| {
        r.run(
            Operation::Resolve {
                paths: vec!["a.txt".into()],
                side: Some(ConflictSide::Ours),
            },
            cx,
        );
        r.run(Operation::Continue(Sequence::Merge), cx);
    });
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert!(r.last_outcome().unwrap().result.is_ok());
        assert_eq!(r.snapshot().unwrap().in_progress, None);
        assert!(r.undo_label().is_some());
    });
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "HEAD"]), "1");

    // Deshacer devuelve main a antes del merge.
    entity.update(cx, Repository::undo);
    cx.run_until_parked();
    assert_eq!(repo.head(), before);
}

/// Los cambios que llegan mientras se calcula el status no se pierden: el
/// status se repite al terminar.
#[gpui::test]
fn status_requests_during_a_refresh_are_not_lost(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea a");
    let entity = open(cx, &repo);
    repo.write("b.txt", "nuevo\n");
    entity.update(cx, Repository::refresh_status);
    repo.write("c.txt", "otro\n");
    entity.update(cx, Repository::refresh_status);
    cx.run_until_parked();
    assert_eq!(
        unstaged(cx, &entity),
        vec![
            ("b.txt".into(), FileStatus::Untracked),
            ("c.txt".into(), FileStatus::Untracked)
        ]
    );
}

/// Un cherry-pick que queda vacío no es un conflicto: se informa como
/// fallo y se sale saltando el paso.
#[gpui::test]
fn an_empty_cherry_pick_is_a_failure_that_can_be_skipped(cx: &mut TestAppContext) {
    use crate::Sequence;
    use freekraken_git::InProgressKind;

    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "igual\n", "Main");
    repo.checkout("tema");
    let picked = repo.commit("a.txt", "igual\n", "Tema");
    repo.checkout("main");
    let before = repo.head();
    let entity = open(cx, &repo);

    entity.update(cx, |r, cx| {
        r.run(Operation::CherryPick(vec![picked.parse().unwrap()]), cx);
    });
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        let outcome = r.last_outcome().unwrap();
        assert!(outcome.result.is_err());
        assert!(!outcome.stopped, "sin conflictos no es una parada");
        let state = r.snapshot().unwrap().in_progress.clone().unwrap();
        assert_eq!(state.kind, InProgressKind::CherryPick);
    });

    entity.update(cx, |r, cx| r.run(Operation::Skip(Sequence::CherryPick), cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert!(r.last_outcome().unwrap().result.is_ok());
        assert_eq!(r.snapshot().unwrap().in_progress, None);
    });
    assert_eq!(repo.head(), before);
}

/// La rama actual contiene sus antecesores, no los de otras ramas.
#[gpui::test]
fn head_contains_its_ancestors_only(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    let base = repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    let main = repo.commit("a.txt", "main\n", "Main");
    repo.checkout("tema");
    let tema = repo.commit("b.txt", "tema\n", "Tema");
    repo.checkout("main");
    let entity = open(cx, &repo);
    entity.read_with(cx, |r, _| {
        let snapshot = r.snapshot().unwrap();
        assert_eq!(snapshot.head_contains(main.parse().unwrap()), Some(true));
        assert_eq!(snapshot.head_contains(base.parse().unwrap()), Some(true));
        assert_eq!(snapshot.head_contains(tema.parse().unwrap()), Some(false));
    });
}

#[gpui::test]
fn compares_a_commit_with_the_working_tree(cx: &mut TestAppContext) {
    use crate::{CompareState, NodeId};
    use freekraken_git::Oid;

    let repo = TestRepo::new();
    let base: Oid = repo.commit("a.txt", "uno\n", "Base").parse().unwrap();
    repo.commit("b.txt", "be\n", "Añade b");
    repo.write("a.txt", "uno\ndos\n");
    let entity = open(cx, &repo);
    let files = |cx: &mut TestAppContext| {
        entity.read_with(cx, |r, _| match r.comparison() {
            CompareState::Ready(c) => {
                assert!(c.to_workdir());
                assert_eq!(c.base, base);
                c.files
                    .iter()
                    .map(|f| f.path.display().to_string())
                    .collect::<Vec<_>>()
            }
            other => panic!("sin comparación: {other:?}"),
        })
    };

    // Desde el menú del commit: lo selecciona y el WIP es la pareja.
    entity.update(cx, |r, cx| r.compare_with_workdir(base, cx));
    cx.run_until_parked();
    assert_eq!(files(cx), ["a.txt", "b.txt"]);
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selected(), Some(NodeId::Commit(base)));
        assert_eq!(r.compare_partner(), Some(Oid::ZERO));
    });

    // Un cambio en disco se refleja sin volver a pedir la comparación.
    repo.write("c.txt", "ce\n");
    repo.git(&["add", "c.txt"]);
    entity.update(cx, Repository::refresh_status);
    cx.run_until_parked();
    assert_eq!(files(cx), ["a.txt", "b.txt", "c.txt"]);

    // Con el WIP seleccionado, Ctrl+clic en un commit compara con el disco.
    entity.update(cx, |r, cx| r.select(NodeId::Wip, cx));
    entity.update(cx, |r, cx| r.compare_with(base, cx));
    cx.run_until_parked();
    assert_eq!(files(cx), ["a.txt", "b.txt", "c.txt"]);
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selected(), Some(NodeId::Wip));
        assert_eq!(r.compare_partner(), Some(base));
    });
}

#[gpui::test]
fn multi_selection_compares_pairs_and_ranges(cx: &mut TestAppContext) {
    use crate::{CompareState, NodeId};
    use freekraken_git::Oid;

    let repo = TestRepo::new();
    let root: Oid = repo.commit("a.txt", "a\n", "Raíz").parse().unwrap();
    let one: Oid = repo.commit("b.txt", "b\n", "Uno").parse().unwrap();
    let two: Oid = repo.commit("c.txt", "c\n", "Dos").parse().unwrap();
    let three: Oid = repo.commit("d.txt", "d\n", "Tres").parse().unwrap();
    let entity = open(cx, &repo);
    let pair = |cx: &mut TestAppContext| {
        entity.read_with(cx, |r, _| match r.comparison() {
            CompareState::Ready(c) => Some((c.base, c.target)),
            _ => None,
        })
    };

    entity.update(cx, |r, cx| r.select(NodeId::Commit(three), cx));
    // Ctrl+clic en otro: diff entre los dos.
    entity.update(cx, |r, cx| r.toggle_marked(one, cx));
    cx.run_until_parked();
    assert_eq!(pair(cx), Some((one, three)));
    // Un tercero: diff combinado desde el padre del más antiguo.
    entity.update(cx, |r, cx| r.toggle_marked(two, cx));
    cx.run_until_parked();
    assert_eq!(pair(cx), Some((root, three)));
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selection(), vec![three, two, one]);
        assert!(r.is_marked(two));
    });
    // Quitar el seleccionado: pasa a serlo otro marcado.
    entity.update(cx, |r, cx| r.toggle_marked(three, cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selection(), vec![two, one]);
    });

    // Mayús+clic: el tramo, aunque sean dos, es un diff combinado.
    entity.update(cx, |r, cx| r.select(NodeId::Commit(two), cx));
    entity.update(cx, |r, cx| r.select_range(three, cx));
    cx.run_until_parked();
    assert_eq!(pair(cx), Some((one, three)));
    entity.update(cx, |r, cx| r.select_range(root, cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selection(), vec![two, one, root]);
    });
    // En la raíz no hay padre: se compara desde ella.
    assert_eq!(pair(cx), Some((root, two)));

    // Un clic normal deshace la selección múltiple.
    entity.update(cx, |r, cx| r.select(NodeId::Commit(one), cx));
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selection(), vec![one]);
        assert!(matches!(r.comparison(), CompareState::None));
    });
}

#[gpui::test]
fn shift_arrows_extend_and_shrink_the_range(cx: &mut TestAppContext) {
    use crate::NodeId;
    use freekraken_git::Oid;

    let repo = TestRepo::new();
    let root: Oid = repo.commit("a.txt", "a\n", "Raíz").parse().unwrap();
    let one: Oid = repo.commit("b.txt", "b\n", "Uno").parse().unwrap();
    let two: Oid = repo.commit("c.txt", "c\n", "Dos").parse().unwrap();
    let entity = open(cx, &repo);

    entity.update(cx, |r, cx| r.select(NodeId::Commit(two), cx));
    // Mayús+↓ dos veces: el tramo baja hasta la raíz.
    entity.update(cx, |r, cx| r.extend_selection(1, cx));
    entity.update(cx, |r, cx| r.extend_selection(1, cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selection(), vec![two, one, root]);
        assert_eq!(r.selection_cursor(), Some(NodeId::Commit(root)));
    });
    // Más allá del final no hace nada.
    entity.update(cx, |r, cx| r.extend_selection(1, cx));
    entity.read_with(cx, |r, _| assert_eq!(r.selection().len(), 3));
    // Mayús+↑ encoge el tramo y, al volver al seleccionado, queda solo él.
    entity.update(cx, |r, cx| r.extend_selection(-1, cx));
    entity.read_with(cx, |r, _| assert_eq!(r.selection(), vec![two, one]));
    entity.update(cx, |r, cx| r.extend_selection(-1, cx));
    cx.run_until_parked();
    entity.read_with(cx, |r, _| {
        assert_eq!(r.selection(), vec![two]);
        assert_eq!(r.selection_cursor(), Some(NodeId::Commit(two)));
    });
}
