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

/// Respuesta a una pregunta de credenciales escrita en el diálogo, con
/// «guardar en el llavero» marcado: se guarda cuando la operación de red
/// sale bien.
#[gpui::test]
fn credentials_are_saved_in_the_keyring_after_a_good_operation(cx: &mut TestAppContext) {
    use freekraken_askpass::{PromptKind, Request};
    use freekraken_workspace::AskpassRequests;

    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    repo.git(&[
        "remote",
        "add",
        "origin",
        &remote.path().display().to_string(),
    ]);
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let h = open_rooted(cx, &repo, |services| {
        services.askpass = Some(AskpassRequests::new(rx));
    });
    let ws = h.workspace.clone();

    let prompt = "Password for 'https://ana@git.casa.test': ";
    let (request, reply) = Request::detached(prompt, PromptKind::Secret);
    tx.unbounded_send(request).unwrap();
    h.cx.run_until_parked();
    // Sin credential helper en git, se ofrece guardar.
    let save = h.cx.debug_bounds("askpass-save").unwrap();
    h.cx.simulate_click(save.center(), gpui::Modifiers::none());
    h.cx.simulate_input("s3creto");
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert_eq!(reply.try_recv().unwrap(), Some("s3creto".to_owned()));
    // Hasta que la operación sale bien no se guarda nada.
    assert_eq!(h.services.git_credentials.get(prompt), None);

    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    ws.update(h.cx, |w, cx| {
        w.run_operation(freekraken_repo_state::Operation::Fetch { remote: None }, cx);
    });
    h.cx.run_until_parked();
    active.read_with(h.cx, |r, _| {
        assert!(r.last_outcome().unwrap().result.is_ok());
    });
    assert_eq!(
        h.services.git_credentials.get(prompt).as_deref(),
        Some("s3creto")
    );

    // Las preferencias lo cuentan y lo olvidan.
    ws.update(h.cx, |w, cx| w.toggle_preferences(cx));
    h.cx.run_until_parked();
    let forgotten = ws.update(h.cx, |w, cx| w.forget_saved_credentials(cx));
    assert_eq!(forgotten, Ok(1));
    assert_eq!(h.services.git_credentials.get(prompt), None);
}

/// Un fetch que falla por un certificado no verificado abre el aviso; al
/// aceptarlo en la sesión, el fetch se repite y sale bien.
#[gpui::test]
fn an_unverified_certificate_can_be_accepted_for_the_session(cx: &mut TestAppContext) {
    let Some(server) = freekraken_test_support::GitHttpServer::start_tls("ana", "s3creto") else {
        eprintln!("sin git http-backend: test saltado");
        return;
    };
    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    // Las credenciales van en la URL: en los tests no hay askpass.
    let url = server.url().replace("https://", "https://ana:s3creto@");
    repo.git(&["remote", "add", "origin", &url]);
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();

    ws.update(h.cx, |w, cx| {
        w.run_operation(freekraken_repo_state::Operation::Fetch { remote: None }, cx);
    });
    h.cx.run_until_parked();
    let err = active.read_with(h.cx, |r, _| r.last_outcome().unwrap().result.clone());
    assert!(err.is_err());

    let accept = h.cx.debug_bounds("cert-trust-session").unwrap();
    h.cx.simulate_click(accept.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    let server_url = server.url().trim_end_matches("repo.git").to_owned();
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.session_trusted_servers()),
        [server_url.clone()]
    );
    active.read_with(h.cx, |r, _| {
        let outcome = r.last_outcome().unwrap();
        assert_eq!(outcome.kind, "fetch");
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
    });

    // Volver a verificarlo lo quita de la sesión.
    ws.update(h.cx, |w, cx| w.verify_server_again(&server_url, cx))
        .unwrap();
    assert!(
        ws.read_with(h.cx, |w, _| w.session_trusted_servers())
            .is_empty()
    );
}

/// La CA propia y los servidores aceptados para siempre se escriben en la
/// configuración de git (global o del repo).
#[gpui::test]
fn custom_ca_and_permanent_trust_go_to_the_git_config(cx: &mut TestAppContext) {
    use freekraken_git_cli::ConfigScope;

    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    let global_dir = tempfile::tempdir().unwrap();
    let global = global_dir.path().join("gitconfig");
    std::fs::write(&global, "").unwrap();
    let ca = global_dir.path().join("ca.pem");
    std::fs::write(&ca, freekraken_test_support::TEST_CERT_PEM).unwrap();
    let global_env = global.display().to_string();
    let h = open_rooted(cx, &repo, move |services| {
        services
            .git_env
            .retain(|(key, _)| key != "GIT_CONFIG_GLOBAL");
        services
            .git_env
            .push(("GIT_CONFIG_GLOBAL".into(), global_env));
    });
    let ws = h.workspace.clone();

    ws.update(h.cx, |w, cx| {
        w.set_custom_ca(ConfigScope::Repo, Some(ca.clone()), cx)
            .unwrap();
        w.set_custom_ca(ConfigScope::Global, Some(ca.clone()), cx)
            .unwrap();
        assert!(
            w.set_custom_ca(
                ConfigScope::Repo,
                Some(global_dir.path().join("no.pem")),
                cx
            )
            .is_err()
        );
        w.trust_server("https://git.casa.test:8443/", true, cx)
            .unwrap();
    });
    assert_eq!(
        repo.git(&["config", "--local", "--get", "http.sslCAInfo"]),
        ca.display().to_string()
    );
    let global_text = std::fs::read_to_string(&global).unwrap();
    assert!(global_text.contains("sslCAInfo"), "{global_text}");
    assert!(
        global_text.contains("[http \"https://git.casa.test:8443/\"]"),
        "{global_text}"
    );

    // La pantalla de preferencias se dibuja con todo eso.
    ws.update(h.cx, |w, cx| w.toggle_preferences(cx));
    h.cx.run_until_parked();

    ws.update(h.cx, |w, cx| {
        w.verify_server_again("https://git.casa.test:8443/", cx)
            .unwrap();
        w.set_custom_ca(ConfigScope::Repo, None, cx).unwrap();
    });
    assert!(
        !std::fs::read_to_string(&global)
            .unwrap()
            .contains("sslVerify")
    );
    assert!(
        repo.git_output(&["config", "--local", "--get", "http.sslCAInfo"])
            .stdout
            .is_empty()
    );
}
