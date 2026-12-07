//! Tests de la vista Jujutsu dentro del workspace: detección del `.jj`
//! colocado y alternancia con la vista Git. No ejecutan `jj`: el `.jj` es
//! de mentira y solo importa que exista.

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use freekraken_settings::Settings;
use freekraken_test_support::TestRepo;
use freekraken_workspace::{Services, ToggleJjView, Workspace};
use gpui::{Entity, TestAppContext, VisualTestContext};

fn open<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
) -> (
    Entity<Workspace>,
    &'a mut VisualTestContext,
    tempfile::TempDir,
) {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let services = Services::for_tests(dir.path()).unwrap();
    let (ws, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(services, Settings::default(), window, cx)
    });
    let path = repo.path().to_path_buf();
    ws.update_in(cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    cx.run_until_parked();
    (ws, cx, dir)
}

fn sample_repo() -> TestRepo {
    let repo = TestRepo::new();
    repo.commit("README.md", "# jj\n", "Primer commit");
    repo
}

#[gpui::test]
fn a_colocated_repo_offers_the_jj_view_and_toggles_back(cx: &mut TestAppContext) {
    let repo = sample_repo();
    std::fs::create_dir_all(repo.path().join(".jj").join("repo")).unwrap();
    let (ws, cx, _data) = open(cx, &repo);

    assert!(ws.read_with(cx, |w, _| w.active_is_jj()));
    assert!(!ws.read_with(cx, |w, _| w.is_jj_view_shown()));

    cx.dispatch_action(ToggleJjView);
    cx.run_until_parked();
    assert!(ws.read_with(cx, |w, _| w.is_jj_view_shown()));

    // Volver a la vista Git del mismo repo en cualquier momento.
    cx.dispatch_action(ToggleJjView);
    cx.run_until_parked();
    assert!(!ws.read_with(cx, |w, _| w.is_jj_view_shown()));
    assert!(ws.read_with(cx, |w, _| w.active_is_jj()));
}

#[gpui::test]
fn a_plain_git_repo_has_no_jj_view(cx: &mut TestAppContext) {
    let repo = sample_repo();
    let (ws, cx, _data) = open(cx, &repo);

    assert!(!ws.read_with(cx, |w, _| w.active_is_jj()));
    cx.dispatch_action(ToggleJjView);
    cx.run_until_parked();
    assert!(!ws.read_with(cx, |w, _| w.is_jj_view_shown()));
}
