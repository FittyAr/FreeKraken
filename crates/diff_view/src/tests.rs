#![allow(
    clippy::unwrap_used,
    clippy::format_collect,
    reason = "datos de prueba legibles"
)]

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use freekraken_git::{FileStatus, LfsPointer, LineSide, Oid, RepoReader, WipSide};
use freekraken_git_gix::GixRepo;
use freekraken_settings::{DiffLayout, DiffSettings, ImageDiffMode};
use freekraken_test_support::TestRepo;
use gpui::component::diff::{DiffFileStatus, DiffLineRange, DiffMode};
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

/// PNG de 2×1 píxeles (rojo y azul).
const TWO_PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xF4, 0x22, 0x7F,
    0x8A, 0x00, 0x00, 0x00, 0x0E, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x42, 0xFF, 0x01, 0x0F, 0xF9, 0x03, 0xFD, 0x85, 0x11, 0x99, 0x76, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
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

/// Commit que cambia la sangría de dos líneas y el texto de otra.
fn whitespace_repo() -> (TestRepo, String) {
    let repo = TestRepo::new();
    repo.commit("a.rs", "fn main() {\nuno();\ndos();\ntres();\n}\n", "Base");
    let head = repo.commit(
        "a.rs",
        "fn main() {\n    uno();\n    dos();\n    TRES();\n}\n",
        "Sangría",
    );
    (repo, head)
}

#[test]
fn whitespace_changes_can_be_hidden() {
    let (repo, head) = whitespace_repo();
    let reader = reader(&repo);
    let target = target(&head, "a.rs", &[]);
    let shown = load_with(reader.as_ref(), &target, false, 4).unwrap();
    assert!(!shown.whitespace_hidden);
    assert_eq!((shown.diff.additions(), shown.diff.deletions()), (3, 3));

    let hidden = load_with(reader.as_ref(), &target, true, 4).unwrap();
    assert!(hidden.whitespace_hidden);
    assert_eq!((hidden.diff.additions(), hidden.diff.deletions()), (1, 1));
    assert_eq!(
        (hidden.files[0].additions(), hidden.files[0].deletions()),
        (1, 1)
    );
}

#[gpui::test]
fn hiding_whitespace_reloads_and_blocks_line_staging(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.rs", "uno\ndos\n", "Base");
    repo.write("a.rs", "  uno\ndos\ntres\n");
    let (view, cx) = view(cx, &repo);
    let wip = DiffTarget {
        commit: Oid::ZERO,
        base: None,
        path: PathBuf::from("a.rs"),
        files: Arc::from([PathBuf::from("a.rs")]),
        wip: Some(WipSide::Unstaged),
    };
    view.update_in(cx, |v, window, cx| v.open(wip, window, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.can_pick_lines()));
    assert_eq!(
        view.read_with(cx, |v, _| v.file_diff().unwrap().additions()),
        2
    );

    view.update(cx, |v, cx| {
        v.change_settings(|s| s.ignore_whitespace = true, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.whitespace_hidden());
        assert_eq!(v.file_diff().unwrap().additions(), 1);
        assert_eq!(v.state().read(cx).files()[0].additions(), 1);
        // Sin espacios el parche no casa con el archivo: no hay staging parcial.
        assert!(!v.can_pick_lines());
        assert!(v.block_positions(cx).is_empty());
    });

    view.update(cx, |v, cx| {
        v.change_settings(|s| s.ignore_whitespace = false, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!v.whitespace_hidden());
        assert!(v.can_pick_lines());
    });
}

#[gpui::test]
fn search_finds_and_steps_through_matches(cx: &mut TestAppContext) {
    let (repo, head) = sample_repo();
    let (view, cx) = view(cx, &repo);
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "src/main.rs", &[]), window, cx);
    });
    cx.run_until_parked();

    // Ctrl+F abre la búsqueda.
    cx.dispatch_action(SearchDiff);
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.search_results()),
        Some((0, None))
    );

    view.update_in(cx, |v, window, cx| {
        v.set_search_query("LÍNEA 2", window, cx);
    });
    cx.run_until_parked();
    // También se buscan las líneas borradas: «línea 2» y «línea 28» (del
    // lado viejo) más «línea 20» a «línea 29» salvo la 28 (del nuevo).
    assert_eq!(
        view.read_with(cx, |v, _| v.search_results()),
        Some((11, Some(0)))
    );
    view.read_with(cx, |v, cx| assert_eq!(v.search_highlights(cx).len(), 11));

    view.update(cx, |v, cx| v.step_match(-1, cx));
    assert_eq!(
        view.read_with(cx, |v, _| v.search_results()),
        Some((11, Some(10)))
    );
    view.update(cx, |v, cx| v.step_match(1, cx));
    assert_eq!(
        view.read_with(cx, |v, _| v.search_results()),
        Some((11, Some(0)))
    );

    view.update_in(cx, |v, window, cx| {
        v.set_search_query("veintiocho", window, cx);
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.search_results()),
        Some((1, Some(0)))
    );

    // Esc dentro de la búsqueda la cierra sin cerrar el diff.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.search_results(), None);
        assert!(v.is_open());
    });
    // Con el foco en el diff y la búsqueda abierta, Esc también la cierra
    // primero.
    cx.dispatch_action(SearchDiff);
    view.update_in(cx, |v, window, cx| {
        let focus = v.state().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.search_results(), None);
        assert!(v.is_open());
    });
    // Sin búsqueda, otro Esc sí cierra el diff.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| !v.is_open()));
}

#[gpui::test]
fn change_navigation_has_shortcuts(cx: &mut TestAppContext) {
    let (repo, head) = sample_repo();
    let (view, cx) = view(cx, &repo);
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "src/main.rs", &[]), window, cx);
    });
    cx.run_until_parked();
    let keys = |action: &dyn gpui::Action, cx: &mut VisualTestContext| {
        cx.update(|window, _| {
            window
                .bindings_for_action(action)
                .iter()
                .map(|b| {
                    b.keystrokes()
                        .iter()
                        .map(|k| {
                            let shift = if k.modifiers().shift { "shift-" } else { "" };
                            format!("{shift}{}", k.key())
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(keys(&NextChange, cx), ["f7"]);
    assert_eq!(keys(&PreviousChange, cx), ["shift-f7"]);
    // Saltan sin cerrar ni recargar el diff.
    cx.dispatch_action(NextChange);
    cx.dispatch_action(NextChange);
    cx.dispatch_action(PreviousChange);
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.file_diff().unwrap().additions()),
        2
    );
}

const LFS_POINTER: &str = "version https://git-lfs.github.com/spec/v1\n\
    oid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\n\
    size 12345\n";

#[test]
fn lfs_pointers_are_shown_as_lfs_files() {
    let repo = TestRepo::new();
    let head = repo.commit("video.mp4", LFS_POINTER, "Vídeo en LFS");
    let loaded = load(reader(&repo).as_ref(), &target(&head, "video.mp4", &[])).unwrap();
    assert!(loaded.is_binary());
    let lfs = loaded.lfs.unwrap();
    assert_eq!(lfs.old, None);
    let pointer = lfs.new.unwrap();
    assert_eq!(pointer.size, 12345);
    assert!(pointer.oid.starts_with("4d7a2146"));
    assert_eq!(lfs.new_local, None);

    // Un archivo normal que pasa a LFS también se muestra como LFS.
    repo.commit("normal.txt", "texto\n", "Normal");
    let moved = repo.commit("normal.txt", LFS_POINTER, "A LFS");
    let loaded = load(reader(&repo).as_ref(), &target(&moved, "normal.txt", &[])).unwrap();
    let lfs = loaded.lfs.unwrap();
    assert!(lfs.old.is_none() && lfs.new.is_some());
}

#[test]
fn downloaded_lfs_images_are_previewed() {
    let repo = TestRepo::new();
    let pointer = LfsPointer {
        algorithm: "sha256".into(),
        oid: "ab".repeat(32),
        size: PIXEL_PNG.len() as u64,
    };
    let text = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {}\n",
        pointer.oid, pointer.size
    );
    let head = repo.commit("logo.png", &text, "Logo en LFS");
    let object = pointer.object_path(&repo.path().join(".git")).unwrap();
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, PIXEL_PNG).unwrap();

    let reader = reader(&repo);
    let target = target(&head, "logo.png", &[]);
    let loaded = load(reader.as_ref(), &target).unwrap();
    let lfs = loaded.lfs.clone().unwrap();
    assert!(lfs.new_local.is_some());
    assert_eq!(loaded.new_image.unwrap().bytes, PIXEL_PNG);

    // «Abrir» copia el objeto a la carpeta temporal con su nombre.
    let opened = binary::external_file(
        reader.as_ref(),
        &target,
        &loaded.diff,
        Some(&lfs),
        LineSide::New,
    )
    .unwrap();
    assert_eq!(opened.file_name().unwrap(), "logo.png");
    assert_eq!(std::fs::read(opened).unwrap(), PIXEL_PNG);
}

#[test]
fn binaries_open_from_a_temporary_copy_or_the_working_tree() {
    let repo = TestRepo::new();
    std::fs::write(repo.path().join("datos.bin"), [0u8, 1, 2, 3]).unwrap();
    repo.git(&["add", "."]);
    let head = repo.commit_staged("Binario");
    std::fs::write(repo.path().join("datos.bin"), [0u8, 9]).unwrap();
    let reader = reader(&repo);

    let committed = target(&head, "datos.bin", &[]);
    let loaded = load(reader.as_ref(), &committed).unwrap();
    let path = binary::external_file(
        reader.as_ref(),
        &committed,
        &loaded.diff,
        None,
        LineSide::New,
    )
    .unwrap();
    assert_eq!(path.file_name().unwrap(), "datos.bin");
    assert_eq!(std::fs::read(&path).unwrap(), [0u8, 1, 2, 3]);
    assert!(path.starts_with(std::env::temp_dir()));
    // El lado viejo de un archivo nuevo no existe.
    assert!(
        binary::external_file(
            reader.as_ref(),
            &committed,
            &loaded.diff,
            None,
            LineSide::Old
        )
        .is_err()
    );

    let wip = DiffTarget {
        commit: Oid::ZERO,
        base: None,
        path: PathBuf::from("datos.bin"),
        files: Arc::from([]),
        wip: Some(WipSide::Unstaged),
    };
    let loaded = load(reader.as_ref(), &wip).unwrap();
    let path =
        binary::external_file(reader.as_ref(), &wip, &loaded.diff, None, LineSide::New).unwrap();
    assert_eq!(
        path.canonicalize().unwrap(),
        repo.path().join("datos.bin").canonicalize().unwrap()
    );
}

#[gpui::test]
fn images_switch_between_comparison_modes(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    std::fs::write(repo.path().join("logo.png"), PIXEL_PNG).unwrap();
    repo.git(&["add", "."]);
    repo.commit_staged("Logo");
    std::fs::write(repo.path().join("logo.png"), TWO_PIXEL_PNG).unwrap();
    let (view, cx) = view(cx, &repo);
    let wip = DiffTarget {
        commit: Oid::ZERO,
        base: None,
        path: PathBuf::from("logo.png"),
        files: Arc::from([]),
        wip: Some(WipSide::Unstaged),
    };
    view.update_in(cx, |v, window, cx| v.open(wip, window, cx));
    cx.run_until_parked();
    // El lado del disco también se previsualiza.
    assert!(view.read_with(cx, |v, _| v.has_both_images()));

    for mode in [
        ImageDiffMode::Swipe,
        ImageDiffMode::OnionSkin,
        ImageDiffMode::SideBySide,
    ] {
        view.update(cx, |v, cx| v.change_settings(|s| s.image_mode = mode, cx));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.settings().image_mode), mode);
    }
    view.update_in(cx, |v, window, cx| {
        v.image_slider
            .update(cx, |s, cx| s.set_value(25., window, cx));
    });
    assert!((view.read_with(cx, DiffView::image_ratio) - 0.25).abs() < f32::EPSILON);
}

#[gpui::test]
fn huge_diffs_wait_for_show_anyway(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("otro.txt", "1\n", "Base");
    let lines: String = (0..crate::display::SOFT_LIMIT_LINES + 10)
        .map(|n| format!("línea {n}\n"))
        .collect();
    let head = repo.commit("enorme.txt", &lines, "Enorme");
    let (view, cx) = view(cx, &repo);
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "enorme.txt", &[]), window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.held.is_some());
        assert!(v.state().read(cx).files().is_empty());
    });

    view.update(cx, DiffView::show_held);
    view.read_with(cx, |v, cx| {
        assert!(v.held.is_none());
        assert_eq!(v.state().read(cx).files().len(), 1);
    });
    // Recargar el mismo archivo no lo vuelve a esconder.
    view.update_in(cx, DiffView::reload);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.held.is_none()));
}

#[gpui::test]
fn commit_blocks_are_reverted_in_the_working_tree(cx: &mut TestAppContext) {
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
        v.open(target(&head, "src/main.rs", &files), window, cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.can_revert_lines()));

    view.update(cx, |v, cx| v.revert_block(0, cx));
    let patch = match events.borrow().last() {
        Some(DiffViewEvent::ApplyPatch {
            patch,
            cached: false,
            reverse: true,
        }) => patch.clone(),
        other => panic!("se esperaba un parche: {other:?}"),
    };
    // Aplicado como lo haría el workspace: solo vuelve el primer bloque.
    let file = repo.path().join("parche.diff");
    std::fs::write(&file, patch).unwrap();
    repo.git(&["apply", "--reverse", "parche.diff"]);
    let text = std::fs::read_to_string(repo.path().join("src/main.rs")).unwrap();
    assert!(text.contains("línea 2\n"));
    assert!(text.contains("línea veintiocho\n"));

    // Ctrl+D pide la herramienta externa con el commit.
    cx.dispatch_action(OpenExternalDiff);
    assert_eq!(
        events.borrow().last(),
        Some(&DiffViewEvent::External {
            path: PathBuf::from("src/main.rs"),
            commit: Some(oid(&head)),
            base: None,
        })
    );
}

/// Archivo de 300 líneas con un cambio al principio y otro al final.
fn long_repo() -> (TestRepo, String) {
    let repo = TestRepo::new();
    let lines: String = (1..=300).map(|n| format!("línea {n}\n")).collect();
    repo.commit("largo.txt", &lines, "Base");
    let changed = lines
        .replace("línea 1\n", "LÍNEA 1\n")
        .replace("línea 300\n", "LÍNEA 300\n");
    let head = repo.commit("largo.txt", &changed, "Cambios");
    (repo, head)
}

#[gpui::test]
fn the_minimap_shows_the_visible_rows(cx: &mut TestAppContext) {
    let (repo, head) = long_repo();
    let (view, cx) = view(cx, &repo);
    view.update(cx, |v, cx| {
        v.change_settings(
            |s| {
                s.full_file = true;
                s.show_minimap = true;
            },
            cx,
        );
    });
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "largo.txt", &[]), window, cx);
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let top = view
        .read_with(cx, |v, _| v.visible.take())
        .expect("la lista pintó filas");
    assert!(top.start < 3.0, "{top:?}");
    assert!(top.end < 250.0, "{top:?}");

    // Al saltar al final, la zona visible baja con la lista.
    view.update(cx, |v, cx| {
        let path = v.state.read(cx).files()[0].path().clone();
        let position = DiffLinePosition::new(path, DiffSide::Modified, 300);
        v.state
            .update(cx, |state, cx| state.scroll_to_line(position, cx));
    });
    cx.run_until_parked();
    let bottom = view
        .read_with(cx, |v, _| v.visible.take())
        .expect("la lista pintó filas");
    assert!(bottom.start > top.end, "{top:?} {bottom:?}");
    assert!(bottom.end > 290.0, "{bottom:?}");

    // La rueda también la mueve.
    let bounds = cx.debug_bounds("diff-with-minimap").unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(2000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let wheeled = view
        .read_with(cx, |v, _| v.visible.take())
        .expect("la lista pintó filas");
    assert!(wheeled.start < bottom.start, "{bottom:?} {wheeled:?}");
}

#[gpui::test]
fn copying_with_another_tab_size_keeps_the_tabs(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("t.rs", "fn a() {\n\tuno();\n}\n", "Base");
    let head = repo.commit("t.rs", "fn a() {\n\tuno();\n\tdos();\n}\n", "Dos");
    let (view, cx) = view(cx, &repo);
    view.update(cx, |v, cx| {
        v.change_settings(
            |s| {
                s.full_file = true;
                s.tab_size = 2;
            },
            cx,
        );
    });
    view.update_in(cx, |v, window, cx| {
        v.open(target(&head, "t.rs", &[]), window, cx);
    });
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| {
        let path = v.state.read(cx).files()[0].path().clone();
        let state = v.state.clone();
        state.update(cx, |state, cx| {
            state.set_selected_lines(Some(DiffLineRange::new(path, DiffSide::Modified, 2, 3)), cx);
            window.focus(&state.focus_handle(cx), cx);
        });
    });
    cx.run_until_parked();
    cx.dispatch_action(gpui::component::input::Copy);
    cx.run_until_parked();
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert_eq!(copied, "\tuno();\n\tdos();\n");
}

#[gpui::test]
fn a_block_of_the_wip_is_discarded(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    let lines: Vec<String> = (1..=20).map(|n| format!("línea {n}")).collect();
    repo.commit("a.txt", &(lines.join("\n") + "\n"), "Crea a");
    let mut changed = lines.clone();
    changed[1] = "DOS".into();
    changed[17] = "DIECIOCHO".into();
    repo.write("a.txt", &(changed.join("\n") + "\n"));
    let (view, cx) = view(cx, &repo);
    let events = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &DiffViewEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });
    view.update_in(cx, |v, window, cx| {
        v.open(
            DiffTarget {
                commit: Oid::ZERO,
                base: None,
                path: "a.txt".into(),
                files: Arc::from([PathBuf::from("a.txt")]),
                wip: Some(WipSide::Unstaged),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();

    view.update(cx, |v, cx| v.discard_block(1, cx));
    let patch = match events.borrow().last() {
        Some(DiffViewEvent::ApplyPatch {
            patch,
            cached: false,
            reverse: true,
        }) => patch.clone(),
        other => panic!("se esperaba un parche: {other:?}"),
    };
    let file = repo.path().join("parche.diff");
    std::fs::write(&file, patch).unwrap();
    repo.git(&["apply", "--reverse", "parche.diff"]);
    let text = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
    assert!(text.contains("DOS\n"));
    assert!(text.contains("línea 18\n"));
}
