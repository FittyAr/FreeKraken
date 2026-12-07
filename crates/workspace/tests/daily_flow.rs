//! Tests del flujo diario (Fase 2): co-autores en la caja de commit,
//! credenciales guardadas y certificados. Usan la raíz de gpui-kit
//! (`Root`), como la app real, para que los diálogos se dibujen.

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use freekraken_git::Person;
use freekraken_repo_state::NodeId;
use freekraken_settings::Settings;
use freekraken_test_support::TestRepo;
use freekraken_workspace::{Services, Workspace};
use gpui::base::Root;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    #[allow(dead_code, reason = "no todos los tests lo usan")]
    services: Services,
    _dir: tempfile::TempDir,
}

fn open_rooted<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
    customize: impl FnOnce(&mut Services),
) -> Harness<'a> {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::for_tests(dir.path()).unwrap();
    services.git_env = repo
        .isolated_env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    customize(&mut services);
    let kept = services.clone();
    let mut workspace = None;
    let window = cx.add_window(|window, cx| {
        let ws = cx.new(|cx| Workspace::new(services, Settings::default(), window, cx));
        workspace = Some(ws.clone());
        Root::new(ws, window, cx)
    });
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.run_until_parked();
    let ws = workspace.unwrap();
    let path = repo.path().to_path_buf();
    ws.update_in(cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    cx.run_until_parked();
    Harness {
        workspace: ws,
        cx,
        services: kept,
        _dir: dir,
    }
}

/// Repo con commits de otras personas y un `.mailmap`.
fn team_repo() -> TestRepo {
    let repo = TestRepo::new();
    repo.commit("README.md", "# equipo\n", "Primer commit");
    for (author, message) in [
        ("Luis <luis@viejo.test>", "Uno"),
        ("Eva <eva@example.com>", "Dos"),
    ] {
        repo.git(&[
            "commit",
            "--quiet",
            "--allow-empty",
            "--author",
            author,
            "-m",
            message,
        ]);
    }
    repo.write(
        ".mailmap",
        "Luis Pérez <luis@example.com> <luis@viejo.test>\n",
    );
    repo
}

#[gpui::test]
fn co_authors_are_written_as_trailers_and_come_back_on_amend(cx: &mut TestAppContext) {
    let repo = team_repo();
    repo.write("nuevo.txt", "hola\n");
    repo.git(&["add", "nuevo.txt"]);
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, |r, cx| r.select(NodeId::Wip, cx));
    h.cx.run_until_parked();

    // Las propuestas salen del historial, con los nombres del .mailmap.
    let luis = Person::new("Luis Pérez", "luis@example.com");
    let eva = Person::new("Eva", "eva@example.com");
    let candidates = ws.read_with(h.cx, |w, _| w.co_author_candidates());
    assert!(candidates.contains(&luis), "{candidates:?}");
    assert!(candidates.contains(&eva), "{candidates:?}");
    assert!(!candidates.iter().any(|p| p.email == "luis@viejo.test"));

    let zoe = Person::new("Zoe", "zoe@example.com");
    ws.update_in(h.cx, |w, window, cx| {
        w.add_co_author(luis.clone(), window, cx);
        w.add_co_author(zoe.clone(), window, cx);
        w.add_co_author(eva.clone(), window, cx);
        // Repetido por correo: no se añade otra vez.
        w.add_co_author(Person::new("LUIS", "Luis@Example.com"), window, cx);
        w.remove_co_author(2, window, cx);
        w.set_commit_message("Con ayuda", "Detalle.", window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.co_authors()),
        vec![luis.clone(), zoe.clone()]
    );

    ws.update_in(h.cx, |w, window, cx| w.commit(window, cx));
    h.cx.run_until_parked();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%B"]),
        "Con ayuda\n\nDetalle.\n\nCo-authored-by: Luis Pérez <luis@example.com>\nCo-authored-by: Zoe <zoe@example.com>"
    );
    // Tras el commit el campo queda vacío.
    assert!(ws.read_with(h.cx, |w, _| w.co_authors()).is_empty());

    // Enmendar trae el mensaje a la caja y los co-autores a su campo.
    ws.update_in(h.cx, |w, window, cx| w.set_amend(true, window, cx));
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, |w, cx| w.commit_message(cx)),
        Some("Con ayuda\n\nDetalle.".to_owned())
    );
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.co_authors()),
        vec![luis.clone(), zoe]
    );
    ws.update_in(h.cx, |w, window, cx| {
        w.remove_co_author(1, window, cx);
        w.commit(window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%B"]),
        "Con ayuda\n\nDetalle.\n\nCo-authored-by: Luis Pérez <luis@example.com>"
    );
    assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]), "4");
}
