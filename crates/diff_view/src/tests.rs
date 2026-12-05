#![allow(
    clippy::unwrap_used,
    clippy::format_collect,
    reason = "datos de prueba legibles"
)]

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use freekraken_git::{FileStatus, Oid, RepoReader};
use freekraken_git_gix::GixRepo;
use freekraken_settings::{DiffLayout, DiffSettings};
use freekraken_test_support::TestRepo;
use gpui::component::diff::{DiffFileStatus, DiffMode};
use gpui::{Entity, TestAppContext, VisualTestContext};
use pretty_assertions::assert_eq;

use super::*;

/// PNG de 1×1 píxel.
const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0x0F, 0x00, 0x00,
    0x01, 0x01, 0x00, 0x05, 0x18, 0xD8, 0x4E, 0x2F, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
    0xAE, 0x42, 0x60, 0x82,
];

fn oid(hex: &str) -> Oid {
    hex.trim().parse().unwrap()
}

fn reader(repo: &TestRepo) -> Arc<dyn RepoReader> {
    Arc::new(GixRepo::discover(repo.path()).unwrap())
}

fn target(commit: &str, path: &str, files: &[&str]) -> DiffTarget {
    DiffTarget {
        base: None,
        commit: oid(commit),
        path: PathBuf::from(path),
        files: files.iter().map(PathBuf::from).collect(),
        wip: None,
    }
}

/// Repo con un archivo de 30 líneas modificado en dos sitios y un archivo nuevo.
fn sample_repo() -> (TestRepo, String) {
    let repo = TestRepo::new();
    let before: String = (1..=30).map(|n| format!("línea {n}\n")).collect();
    repo.commit("src/main.rs", &before, "Base");
    let after = before.replacen("línea 2\n", "línea dos\n", 1).replacen(
        "línea 28\n",
        "línea veintiocho\n",
        1,
    );
    repo.write("src/main.rs", &after);
    repo.write("nuevo.txt", "hola\n");
    repo.git(&["add", "."]);
    let head = repo.commit_staged("Cambios");
    (repo, head)
}

#[test]
fn neighbors_follow_the_commit_file_order() {
    let files = [PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
    let b = PathBuf::from("b");
    assert_eq!(neighbor(&files, &b, -1), Some(&files[0]));
    assert_eq!(neighbor(&files, &b, 1), Some(&files[2]));
    assert_eq!(neighbor(&files, &files[0], -1), None);
    assert_eq!(neighbor(&files, &files[2], 1), None);
    assert_eq!(neighbor(&files, &PathBuf::from("x"), 1), None);
}

#[test]
fn context_follows_settings() {
    let mut settings = DiffSettings::default();
    assert_eq!(context_lines(&settings), Some(3));
    settings.context_lines = 500;
    assert_eq!(context_lines(&settings), Some(50));
    settings.full_file = true;
    assert_eq!(context_lines(&settings), None);
}

#[test]
fn text_diffs_parse_into_one_file_with_the_whole_source() {
    let (repo, head) = sample_repo();
    let loaded = load(
        reader(&repo).as_ref(),
        &target(&head, "src/main.rs", &["nuevo.txt", "src/main.rs"]),
    )
    .unwrap();
    assert_eq!(loaded.files.len(), 1);
    let file = &loaded.files[0];
    assert_eq!(file.path().as_ref(), "src/main.rs");
    assert_eq!(file.status(), DiffFileStatus::Modified);
    assert_eq!((file.additions(), file.deletions()), (2, 2));
    // El parche trae todas las líneas para poder desplegar el contexto.
    assert_eq!(file.source_lines().count(), 32);
    assert_eq!(file.language().as_ref(), "rust");
}

/// Nombre con espacios y comillas (Windows no admite `"` en un nombre).
const RENAMED: &str = if cfg!(windows) {
    "con espacio 'raro'.txt"
} else {
    "con espacio \"raro\".txt"
};

#[test]
fn renames_and_new_files_keep_their_status() {
    let repo = TestRepo::new();
    let text: String = (1..=20).map(|n| format!("{n}\n")).collect();
    repo.commit("viejo.txt", &text, "Base");
    repo.git(&["mv", "viejo.txt", RENAMED]);
    repo.write("otro.txt", "x\n");
    repo.git(&["add", "."]);
    let head = repo.commit_staged("Renombra");
    let reader = reader(&repo);

    let renamed = load(reader.as_ref(), &target(&head, RENAMED, &[])).unwrap();
    assert_eq!(renamed.diff.status, FileStatus::Renamed);
    assert_eq!(renamed.files[0].status(), DiffFileStatus::Renamed);
    assert_eq!(
        renamed.files[0].original_path().map(AsRef::as_ref),
        Some("viejo.txt")
    );

    let added = load(reader.as_ref(), &target(&head, "otro.txt", &[])).unwrap();
    assert_eq!(added.files[0].status(), DiffFileStatus::Added);
}

#[test]
fn images_are_loaded_for_preview() {
    let repo = TestRepo::new();
    std::fs::write(repo.path().join("logo.png"), PIXEL_PNG).unwrap();
    repo.git(&["add", "."]);
    let head = repo.commit_staged("Imagen");
    let loaded = load(reader(&repo).as_ref(), &target(&head, "logo.png", &[])).unwrap();
    assert!(loaded.diff.binary);
    assert!(loaded.files.is_empty());
    assert!(loaded.old_image.is_none());
    assert_eq!(loaded.new_image.unwrap().bytes, PIXEL_PNG);
}

fn view<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
) -> (Entity<DiffView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        init(cx);
    });
    let reader = reader(repo);
    let (view, cx) =
        cx.add_window_view(move |_, cx| DiffView::new(reader, DiffSettings::default(), cx));
    (view, cx)
}

#[gpui::test]
fn opens_steps_and_closes(cx: &mut TestAppContext) {
    let (repo, head) = sample_repo();
    let (view, cx) = view(cx, &repo);
    let events = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &DiffViewEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });

    let files = ["nuevo.txt", "src/main.rs"];
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "nuevo.txt", &files), window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(v.file_diff().unwrap().path, Path::new("nuevo.txt"));
        assert_eq!(v.state().read(cx).files().len(), 1);
    });

    cx.dispatch_action(NextFile);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.file_diff().unwrap().path, Path::new("src/main.rs"));
        assert_eq!(v.file_diff().unwrap().additions(), 2);
    });
    // Ya está en el último archivo: no se mueve.
    cx.dispatch_action(NextFile);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.target().unwrap().path, Path::new("src/main.rs"));
    });

    cx.dispatch_action(CloseDiff);
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| !v.is_open()));
    assert_eq!(*events.borrow(), vec![DiffViewEvent::Closed]);
}

#[gpui::test]
fn settings_change_the_component_state(cx: &mut TestAppContext) {
    let (repo, head) = sample_repo();
    let (view, cx) = view(cx, &repo);
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "src/main.rs", &[]), window, cx);
    });
    cx.run_until_parked();

    view.update(cx, |v, cx| {
        v.change_settings(
            |s| {
                s.layout = DiffLayout::Split;
                s.full_file = true;
            },
            cx,
        );
    });
    view.read_with(cx, |v, cx| {
        let state = v.state().read(cx);
        assert_eq!(state.mode(), DiffMode::Split);
        assert_eq!(state.context_lines(), None);
        assert_eq!(v.settings().layout, DiffLayout::Split);
    });
}

#[gpui::test]
fn missing_files_report_an_error(cx: &mut TestAppContext) {
    let (repo, head) = sample_repo();
    let (view, cx) = view(cx, &repo);
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "no-existe.txt", &[]), window, cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.error().is_some() && v.file_diff().is_none()));
}
