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

    ws.update_in(h.cx, Workspace::commit);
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
        ws.read_with(h.cx, Workspace::commit_message),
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
    ws.update(h.cx, Workspace::toggle_preferences);
    h.cx.run_until_parked();
    let forgotten = ws.update(h.cx, Workspace::forget_saved_credentials);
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

    // El aviso muestra la huella del certificado que presenta el servidor.
    assert!(h.cx.debug_bounds("cert-fingerprint").is_some());
    let accept = h.cx.debug_bounds("cert-trust-session").unwrap();
    h.cx.simulate_click(accept.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    let server_url = server.url().trim_end_matches("repo.git").to_owned();
    // Se acepta ese certificado concreto: sin verificar la cadena, pero con
    // la clave pública fijada.
    let pin = freekraken_askpass::fetch_certificate(&server_url)
        .unwrap()
        .pin;
    let config = active.read_with(h.cx, |r, _| r.git().config_overrides().to_vec());
    assert!(
        config.contains(&(format!("http.{server_url}.pinnedPubkey"), pin)),
        "{config:?}"
    );
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.session_trusted_servers()),
        std::slice::from_ref(&server_url)
    );
    // Tras un fetch que sale bien va el avance rápido de las ramas que
    // siguen a su upstream; solo ocurre si el fetch se repitió y funcionó.
    active.read_with(h.cx, |r, _| {
        let outcome = r.last_outcome().unwrap();
        assert_eq!(outcome.kind, "fast_forward_tracking");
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

/// Un clonado que falla por el certificado también ofrece aceptarlo; al
/// hacerlo se repite y el repo se abre.
#[gpui::test]
fn cloning_offers_to_accept_the_certificate(cx: &mut TestAppContext) {
    let Some(server) = freekraken_test_support::GitHttpServer::start_tls("ana", "s3creto") else {
        eprintln!("sin git http-backend: test saltado");
        return;
    };
    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    let tabs = ws.read_with(h.cx, |w, _| w.tab_count());
    let dest = tempfile::tempdir().unwrap();
    let options = freekraken_git_cli::CloneOptions {
        url: server.url().replace("https://", "https://ana:s3creto@"),
        dest: dest.path().join("clon"),
        ..Default::default()
    };
    ws.update_in(h.cx, |w, window, cx| {
        w.start_clone(options, None, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), tabs);

    assert!(h.cx.debug_bounds("cert-fingerprint").is_some());
    let accept = h.cx.debug_bounds("cert-trust-session").unwrap();
    h.cx.simulate_click(accept.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(dest.path().join("clon/.git").is_dir());
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), tabs + 1);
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
        w.set_custom_ca(ConfigScope::Repo, Some(&ca), cx).unwrap();
        w.set_custom_ca(ConfigScope::Global, Some(&ca), cx).unwrap();
        assert!(
            w.set_custom_ca(
                ConfigScope::Repo,
                Some(&global_dir.path().join("no.pem")),
                cx
            )
            .is_err()
        );
        w.trust_server("https://git.casa.test:8443/", "sha256//abc=", true, cx)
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
    assert!(global_text.contains("sha256//abc="), "{global_text}");

    // La pantalla de preferencias se dibuja con todo eso.
    ws.update(h.cx, Workspace::toggle_preferences);
    h.cx.run_until_parked();

    ws.update(h.cx, |w, cx| {
        w.verify_server_again("https://git.casa.test:8443/", cx)
            .unwrap();
        w.set_custom_ca(ConfigScope::Repo, None, cx).unwrap();
    });
    let global_text = std::fs::read_to_string(&global).unwrap();
    assert!(!global_text.contains("sslVerify"), "{global_text}");
    assert!(!global_text.contains("pinnedPubkey"), "{global_text}");
    assert!(
        repo.git_output(&["config", "--local", "--get", "http.sslCAInfo"])
            .stdout
            .is_empty()
    );
}

/// Repo con un remoto desnudo y `main` publicada con upstream.
fn repo_with_remote() -> (TestRepo, TestRepo) {
    let remote = TestRepo::bare();
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    (repo, remote)
}

/// Otro clon del remoto sube un commit a `main`.
fn push_from_elsewhere(remote: &TestRepo) {
    push_from_elsewhere_to(remote, "b.txt");
}

/// Como [`push_from_elsewhere`], con el archivo `file`.
fn push_from_elsewhere_to(remote: &TestRepo, file: &str) {
    let other = tempfile::tempdir().unwrap();
    let path = other.path().join("otro");
    let run = |args: &[&str], dir: &std::path::Path| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .envs(remote.isolated_env())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    run(
        &["clone", "-q", remote.path().to_str().unwrap(), "otro"],
        other.path(),
    );
    std::fs::write(path.join(file), "b\n").unwrap();
    run(&["add", file], &path);
    run(&["commit", "-q", "-m", "De otra persona"], &path);
    run(&["push", "-q", "origin", "main"], &path);
}

/// Un push rechazado porque el remoto tiene commits nuevos ofrece hacer
/// pull y repetir el push; al aceptarlo, los dos commits llegan al remoto.
#[gpui::test]
fn a_rejected_push_offers_to_pull_and_retry(cx: &mut TestAppContext) {
    let (repo, remote) = repo_with_remote();
    push_from_elsewhere(&remote);
    repo.commit("c.txt", "c\n", "Mío");
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    let push = freekraken_git_cli::PushOptions {
        remote: "origin".into(),
        branch: "main".into(),
        ..Default::default()
    };
    ws.update(h.cx, |w, cx| {
        w.run_operation(freekraken_repo_state::Operation::Push(push), cx);
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("push-rejected-force").is_some());
    let pull = h.cx.debug_bounds("push-rejected-pull").unwrap();
    h.cx.simulate_click(pull.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();

    let log = remote.git(&["log", "--format=%s", "main"]);
    assert!(log.contains("Mío"), "{log}");
    assert!(log.contains("De otra persona"), "{log}");
    assert!(repo.path().join("b.txt").exists());
}

/// El mensaje a medio escribir se guarda por rama: al cambiar de rama la
/// caja queda limpia y al volver regresa.
#[gpui::test]
fn commit_drafts_are_kept_per_branch(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["branch", "tema"]);
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message("A medias", "Falta algo.", window, cx);
    });
    h.cx.run_until_parked();

    ws.update(h.cx, |w, cx| w.checkout_branch("tema", cx));
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["branch", "--show-current"]), "tema");
    assert_eq!(
        ws.read_with(h.cx, Workspace::commit_message),
        Some(String::new())
    );

    ws.update(h.cx, |w, cx| w.checkout_branch("main", cx));
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, Workspace::commit_message),
        Some("A medias\n\nFalta algo.".to_owned())
    );
}

/// La caja cuenta los caracteres del resumen y avisa si pasa del límite de
/// las preferencias.
#[gpui::test]
fn a_long_summary_shows_its_length(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("b.txt", "b\n");
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, |r, cx| r.select(NodeId::Wip, cx));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message("corto", "", window, cx);
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("wip-summary-length").is_some());
    assert!(h.cx.debug_bounds("wip-summary-too-long").is_none());
    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message(&"x".repeat(80), "", window, cx);
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("wip-summary-too-long").is_some());
}

/// Un `index.lock` que quedó de otro git: el aviso ofrece borrarlo y, al
/// aceptarlo, la operación se repite y sale bien.
#[gpui::test]
fn a_leftover_lock_file_can_be_removed_and_retried(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("a.txt", "b\n");
    let h = open_rooted(cx, &repo, |_| {});
    let lock = repo.path().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let ws = h.workspace.clone();
    ws.update(h.cx, |w, cx| {
        w.run_operation(freekraken_repo_state::Operation::StageAll, cx);
    });
    h.cx.run_until_parked();
    let remove = h.cx.debug_bounds("lock-remove").unwrap();
    h.cx.simulate_click(remove.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert!(!lock.exists());
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "a.txt");
}

/// Ctrl+B escribe el nombre en la fila del commit; si no cumple la regla
/// del repo, se vuelve a pedir con lo escrito (BR-01).
#[gpui::test]
fn a_branch_is_named_in_the_graph_and_follows_the_rule(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    let first = repo.commit("a.txt", "a\n", "Base");
    repo.commit("a.txt", "b\n", "Otro");
    repo.git(&["config", "freekraken.branchPattern", "^tema/"]);
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, |r, cx| {
        r.select(NodeId::Commit(first.parse().unwrap()), cx);
    });
    h.cx.run_until_parked();

    let graph = ws.read_with(h.cx, |w, _| w.active_graph()).unwrap();
    let written = |cx: &mut VisualTestContext| {
        graph.read_with(cx, |g, cx| {
            g.branch_input().map(|i| i.read(cx).value().to_string())
        })
    };
    h.cx.dispatch_action(freekraken_workspace::actions::NewBranch);
    h.cx.run_until_parked();
    assert_eq!(written(h.cx).as_deref(), Some(""));
    h.cx.simulate_input("sin regla");
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "main");
    assert_eq!(written(h.cx).as_deref(), Some("sin-regla"));

    graph
        .read_with(h.cx, |g, _| g.branch_input().cloned())
        .unwrap()
        .update_in(h.cx, |input, window, cx| {
            input.set_value("tema/uno", window, cx);
        });
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "tema/uno");
    assert_eq!(repo.head(), first);
    assert_eq!(written(h.cx), None);

    // Esc lo deja sin crear nada.
    h.cx.dispatch_action(freekraken_workspace::actions::NewBranch);
    h.cx.run_until_parked();
    h.cx.simulate_input("tema/dos");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert_eq!(written(h.cx), None);
    assert_eq!(repo.git(&["branch", "--list", "tema/dos"]), "");
}

/// Cambiar a una rama remota cuya local solo está por detrás la avanza
/// (BR-04).
#[gpui::test]
fn checking_out_a_remote_branch_fast_forwards_the_local_one(cx: &mut TestAppContext) {
    let (repo, remote) = repo_with_remote();
    push_from_elsewhere(&remote);
    repo.git(&["fetch", "-q", "origin"]);
    repo.git(&["switch", "-q", "-c", "tema"]);
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();

    ws.update(h.cx, |w, cx| w.checkout_remote("origin", "main", cx));
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "main");
    assert_eq!(repo.head(), repo.git(&["rev-parse", "origin/main"]));
    assert!(repo.path().join("b.txt").exists());

    // Con commits propios no se toca.
    repo.commit("c.txt", "c\n", "Mío");
    push_from_elsewhere_to(&remote, "d.txt");
    repo.git(&["fetch", "-q", "origin"]);
    let mine = repo.head();
    repo.git(&["switch", "-q", "tema"]);
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, freekraken_repo_state::Repository::reload);
    h.cx.run_until_parked();
    ws.update(h.cx, |w, cx| w.checkout_remote("origin", "main", cx));
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "main");
    assert_eq!(repo.head(), mine);
}

/// Sin rama se ve el aviso, y desde él se vuelve a la última (BR-10).
#[gpui::test]
fn a_detached_head_is_always_visible(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.git(&["switch", "-q", "-c", "tema"]);
    repo.commit("a.txt", "b\n", "Tema");
    repo.git(&["switch", "-q", "--detach", "main"]);
    let h = open_rooted(cx, &repo, |_| {});
    let button = h.cx.debug_bounds("detached-return").unwrap();
    h.cx.simulate_click(button.center(), gpui::Modifiers::default());
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "tema");
    assert!(h.cx.debug_bounds("detached-return").is_none());
}

/// Si el filtro oculta archivos que van al commit, se pregunta antes
/// (STAGE-07).
#[gpui::test]
fn a_commit_with_files_hidden_by_the_filter_asks_first(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("a.txt", "b\n");
    repo.write("nuevo.txt", "n\n");
    repo.git(&["add", "-A"]);
    let h = open_rooted(cx, &repo, |_| {});
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message("Dos archivos", "", window, cx);
        w.toggle_change_kind(freekraken_workspace::ChangeKind::New, cx);
        w.commit(window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Base");

    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Dos archivos");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}
