#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use freekraken_git::{Blame, BlameHunk, CommitInfo, Oid, RepoReader, Signature};
use freekraken_git_gix::GixRepo;
use freekraken_settings::DiffSettings;
use freekraken_test_support::TestRepo;
use gpui::{Entity, TestAppContext, VisualTestContext};
use pretty_assertions::assert_eq;

use crate::blame::{BlameModel, BlameRow};
use crate::{BlameView, FileHistoryView, HistoryEvent, SelectNext};

fn oid(n: u8) -> Oid {
    Oid::from_bytes(&[n; 20]).unwrap()
}

fn commit(n: u8, time: i64) -> CommitInfo {
    let sig = Signature {
        name: "Ana".into(),
        email: "ana@example.com".into(),
        time,
        offset: 0,
    };
    CommitInfo {
        oid: oid(n),
        parents: vec![],
        author: sig.clone(),
        committer: sig,
        summary: format!("commit {n}"),
        co_authors: Vec::new(),
    }
}

#[test]
fn blame_rows_mark_hunk_starts_and_age() {
    let blame = Blame {
        path: PathBuf::from("a.txt"),
        lines: vec!["a".into(), "b".into(), "c".into()],
        hunks: vec![
            BlameHunk {
                start: 1,
                len: 2,
                commit: oid(2),
                source_path: None,
            },
            BlameHunk {
                start: 3,
                len: 1,
                commit: oid(1),
                source_path: None,
            },
        ],
        commits: vec![commit(2, 200), commit(1, 100)],
    };
    let model = BlameModel::new(blame);
    assert_eq!(
        model.rows,
        vec![
            BlameRow {
                commit: 0,
                first: true,
                age: 1.0,
                author: 0,
            },
            BlameRow {
                commit: 0,
                first: false,
                age: 1.0,
                author: 0,
            },
            BlameRow {
                commit: 1,
                first: true,
                age: 0.0,
                author: 0,
            },
        ]
    );
}

fn sample() -> (TestRepo, Oid) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea");
    repo.commit("a.txt", "uno\ndos\n", "Añade dos");
    let head = repo.commit("a.txt", "uno\ndos\ntres\n", "Añade tres");
    (repo, head.trim().parse().unwrap())
}

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_diff_view::init(cx);
        crate::init(cx);
    });
}

fn reader(repo: &TestRepo) -> Arc<dyn RepoReader> {
    Arc::new(GixRepo::discover(repo.path()).unwrap())
}

fn history_view<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
) -> (Entity<FileHistoryView>, &'a mut VisualTestContext) {
    setup(cx);
    let reader = reader(repo);
    cx.add_window_view(move |_, cx| FileHistoryView::new(reader, DiffSettings::default(), cx))
}

#[gpui::test]
fn history_lists_revisions_and_shows_their_diff(cx: &mut TestAppContext) {
    let (repo, head) = sample();
    let (view, cx) = history_view(cx, &repo);
    view.update_in(cx, |v, window, cx| v.open(head, "a.txt".into(), window, cx));
    cx.run_until_parked();

    let summaries: Vec<String> = view.read_with(cx, |v, _| {
        v.revisions()
            .unwrap()
            .iter()
            .map(|r| r.commit.summary.clone())
            .collect()
    });
    assert_eq!(summaries, vec!["Añade tres", "Añade dos", "Crea"]);

    // Flecha abajo pasa al commit anterior y su diff se carga.
    cx.dispatch_action(SelectNext);
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(v.selected().unwrap().commit.summary, "Añade dos");
        let diff = v.diff().read(cx);
        assert_eq!(
            diff.target().unwrap().commit,
            v.selected().unwrap().commit.oid
        );
        assert_eq!(diff.file_diff().unwrap().additions(), 1);
    });
}

#[gpui::test]
fn closing_the_embedded_diff_closes_the_history(cx: &mut TestAppContext) {
    let (repo, head) = sample();
    let (view, cx) = history_view(cx, &repo);
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = closed.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &HistoryEvent, _| {
            if *event == HistoryEvent::Closed {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        })
        .detach();
    });
    view.update_in(cx, |v, window, cx| v.open(head, "a.txt".into(), window, cx));
    cx.run_until_parked();
    let diff = view.read_with(cx, |v, _| v.diff().clone());
    diff.update(cx, freekraken_diff_view::DiffView::close);
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| !v.is_open()));
    assert!(closed.load(std::sync::atomic::Ordering::Relaxed));
}

#[gpui::test]
fn blame_view_loads_and_selects_lines(cx: &mut TestAppContext) {
    let (repo, head) = sample();
    setup(cx);
    let reader = reader(&repo);
    let (view, cx) = cx.add_window_view(move |_, cx| BlameView::new(reader, cx));
    view.update_in(cx, |v, window, cx| v.open(head, "a.txt".into(), window, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.path(), Some(Path::new("a.txt")));
        assert_eq!(v.blame().unwrap().lines.len(), 3);
        assert_eq!(v.selected_commit().unwrap().summary, "Crea");
    });
    cx.dispatch_action(SelectNext);
    cx.dispatch_action(SelectNext);
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_commit().unwrap().summary.clone()),
        "Añade tres"
    );
}
