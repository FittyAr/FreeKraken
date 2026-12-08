//! Flujo completo contra remotos de verdad que corren en la máquina: un
//! servidor HTTP con autenticación básica, uno HTTPS con un certificado
//! autofirmado y un `sshd` efímero. Las credenciales las pide git al
//! askpass de FreeKraken (el binario `freekraken-askpass-test`, que hace lo
//! mismo que la app), y aquí las responde un hilo en lugar de la ventana.
//!
//! Si la máquina no tiene `git http-backend` o OpenSSH, el test lo dice y
//! se salta. Lo que falta para validar contra GitHub y GitLab reales está
//! en `docs/PLAN.md` (Fase 2).

#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use freekraken_askpass::{AskpassServer, PromptKind, SavedCredentials, SavedKind};
use freekraken_git_cli::{
    CloneOptions, CommitOptions, ConfigScope, GitCli, LocalChanges, PushOptions,
    certificate_failure, verify_key,
};
use freekraken_test_support::{GitHttpServer, SshServer, TEST_CERT_PEM};
use pretty_assertions::assert_eq;

/// Preguntas recibidas: texto y tipo.
type Asked = Arc<Mutex<Vec<(String, PromptKind)>>>;

/// Servidor de askpass que responde con `answer` y anota cada pregunta.
fn start_askpass(
    answer: impl Fn(&str, PromptKind) -> Option<String> + Send + Sync + 'static,
) -> (AskpassServer, Asked) {
    let asked: Asked = Arc::default();
    let log = asked.clone();
    let server = AskpassServer::start(
        PathBuf::from(env!("CARGO_BIN_EXE_freekraken-askpass-test")),
        move |request| {
            log.lock()
                .unwrap()
                .push((request.prompt.clone(), request.kind));
            let reply = answer(&request.prompt, request.kind);
            request.answer(reply);
        },
    )
    .unwrap();
    (server, asked)
}

/// `git` aislado de la configuración del usuario, con el askpass y la
/// configuración global en `home`.
fn cli(dir: &Path, home: &Path, askpass: &AskpassServer) -> GitCli {
    let global = home.join("gitconfig");
    if !global.exists() {
        std::fs::write(&global, "").unwrap();
    }
    let git = GitCli::new(dir)
        .without_trash()
        .with_env("HOME", home)
        .with_env("GIT_CONFIG_NOSYSTEM", "1")
        .with_env("GIT_CONFIG_GLOBAL", &global)
        .with_env("GIT_AUTHOR_NAME", "Ana Prueba")
        .with_env("GIT_AUTHOR_EMAIL", "ana@example.com")
        .with_env("GIT_COMMITTER_NAME", "Ana Prueba")
        .with_env("GIT_COMMITTER_EMAIL", "ana@example.com")
        // Sin el idioma del usuario: así se comprueba también que las
        // preguntas se reconocen por la URL.
        .with_env("LC_ALL", "C");
    askpass
        .env()
        .into_iter()
        .fold(git, |git, (key, value)| git.with_env(key, value))
}

fn no_progress(_: freekraken_git_cli::Progress) {}

fn clone_into(url: &str, dest: &Path, base: &GitCli) -> freekraken_git::Result<()> {
    let options = CloneOptions {
        url: url.to_owned(),
        dest: dest.to_path_buf(),
        branch: None,
        depth: None,
        blobless: false,
        recurse_submodules: false,
        ..CloneOptions::default()
    };
    freekraken_git_cli::clone(&options, base, &AtomicBool::new(false), &mut no_progress).map(|_| ())
}

fn push(git: &GitCli, branch: &str) -> freekraken_git::Result<()> {
    let options = PushOptions {
        remote: "origin".into(),
        branch: branch.into(),
        remote_branch: None,
        set_upstream: true,
        force_with_lease: false,
        follow_tags: false,
    };
    git.push(&options, &AtomicBool::new(false), &mut no_progress)
        .map(|_| ())
}

fn fetch(git: &GitCli) -> freekraken_git::Result<()> {
    git.fetch(
        Some("origin"),
        false,
        &AtomicBool::new(false),
        &mut no_progress,
    )
    .map(|_| ())
}

/// Clonar → rama → editar → commit parcial → push, y comprobar el
/// resultado desde otro clon.
fn daily_flow(url: &str, work: &Path, base: &GitCli) {
    let first = work.join("primero");
    clone_into(url, &first, base).unwrap();
    let git = base.at(first.clone());
    std::fs::write(first.join("README.md"), "# remoto\n").unwrap();
    git.stage_all().unwrap();
    git.commit(&CommitOptions {
        message: "Primer commit".into(),
        ..CommitOptions::default()
    })
    .unwrap();
    push(&git, "main").unwrap();

    git.create_branch("tema", "HEAD", true).unwrap();
    std::fs::write(first.join("README.md"), "# remoto\n\nmás\n").unwrap();
    std::fs::write(first.join("borrador.txt"), "sin commitear\n").unwrap();
    git.stage(&[PathBuf::from("README.md")]).unwrap();
    git.commit(&CommitOptions {
        message: "Cambio parcial".into(),
        ..CommitOptions::default()
    })
    .unwrap();
    push(&git, "tema").unwrap();

    let second = work.join("segundo");
    clone_into(url, &second, base).unwrap();
    let other = base.at(second.clone());
    fetch(&other).unwrap();
    other.checkout("tema", false, LocalChanges::Keep).unwrap();
    assert_eq!(
        std::fs::read_to_string(second.join("README.md")).unwrap(),
        "# remoto\n\nmás\n"
    );
    // Lo que no se stageó no viajó.
    assert!(!second.join("borrador.txt").exists());
}

#[test]
fn http_with_basic_auth_asks_and_saves_credentials() {
    let Some(server) = GitHttpServer::start("ana", "s3creto") else {
        eprintln!("sin git http-backend: test saltado");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    // El askpass responde como la app: primero lo guardado en el llavero
    // y, si no hay nada, lo que escribiría el usuario (que pide guardarlo).
    let saved = SavedCredentials::in_memory();
    let store = saved.clone();
    let (askpass, asked) = start_askpass(move |prompt, _| {
        if let Some(answer) = store.get(prompt) {
            return Some(answer);
        }
        let answer = match SavedKind::of(prompt)? {
            SavedKind::Username { .. } => "ana",
            SavedKind::Password { .. } => "s3creto",
            SavedKind::Passphrase { .. } => return None,
        };
        store.save(prompt, answer).unwrap();
        Some(answer.to_owned())
    });
    let base = cli(work.path(), home.path(), &askpass);

    // Sin credential helper, la app ofrece guardar en el llavero.
    let url = server.url();
    let kind = SavedKind::of(&format!("Username for '{url}': ")).unwrap();
    assert_eq!(base.credential_helper(&kind.https_url().unwrap()), None);

    daily_flow(&url, work.path(), &base);

    // Solo se preguntó una vez el usuario y una la contraseña; el resto
    // salió del llavero.
    let asked = asked.lock().unwrap().clone();
    assert!(asked.len() >= 2, "{asked:?}");
    assert_eq!(saved.count(), 2);
    let kinds: Vec<_> = asked
        .iter()
        .map(|(prompt, kind)| (SavedKind::of(prompt).unwrap(), *kind))
        .collect();
    assert!(
        kinds
            .iter()
            .any(|(k, kind)| matches!(k, SavedKind::Username { .. }) && *kind == PromptKind::Text)
    );
    assert!(kinds.iter().any(|(k, kind)| matches!(k, SavedKind::Password { .. })
        && *kind == PromptKind::Secret));
    assert!(server.unauthorized() > 0);
}

#[test]
fn http_with_a_wrong_password_fails_with_an_auth_error() {
    let Some(server) = GitHttpServer::start("ana", "s3creto") else {
        eprintln!("sin git http-backend: test saltado");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (askpass, _) = start_askpass(|prompt, _| {
        Some(match SavedKind::of(prompt)? {
            SavedKind::Username { .. } => "ana".to_owned(),
            _ => "mala".to_owned(),
        })
    });
    let base = cli(work.path(), home.path(), &askpass);
    let err = clone_into(&server.url(), &work.path().join("x"), &base)
        .unwrap_err()
        .to_string();
    assert!(
        err.to_lowercase().contains("authentication failed"),
        "{err}"
    );

    // Cancelar la pregunta también falla, sin colgarse.
    let (askpass, _) = start_askpass(|_, _| None);
    let base = cli(work.path(), home.path(), &askpass);
    assert!(clone_into(&server.url(), &work.path().join("y"), &base).is_err());
}

#[test]
fn https_with_a_self_signed_certificate() {
    let Some(server) = GitHttpServer::start_tls("ana", "s3creto") else {
        eprintln!("sin git http-backend: test saltado");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (askpass, _) = start_askpass(|prompt, _| {
        Some(match SavedKind::of(prompt)? {
            SavedKind::Username { .. } => "ana".to_owned(),
            _ => "s3creto".to_owned(),
        })
    });
    let base = cli(work.path(), home.path(), &askpass);
    let url = server.url();

    // Sin confiar en el certificado, git falla y se reconoce el servidor.
    let err = clone_into(&url, &work.path().join("rechazado"), &base)
        .unwrap_err()
        .to_string();
    let host = url.trim_end_matches("repo.git");
    assert_eq!(certificate_failure(&err).as_deref(), Some(host), "{err}");

    // Aceptarlo en la sesión: `-c http.<servidor>.sslVerify=false`.
    let session = base.clone().with_config(verify_key(host), "false");
    clone_into(&url, &work.path().join("temporal"), &session).unwrap();

    // Aceptarlo para siempre, en la configuración global.
    base.set_server_verification(host, false).unwrap();
    assert_eq!(base.unverified_servers(), [host]);
    clone_into(&url, &work.path().join("siempre"), &base).unwrap();
    base.set_server_verification(host, true).unwrap();

    // Lo más seguro: su certificado como CA propia, con la verificación
    // activada (global para clonar, o del repo después).
    let ca = home.path().join("ca.pem");
    std::fs::write(&ca, TEST_CERT_PEM).unwrap();
    base.set_ssl_ca_info(ConfigScope::Global, Some(&ca))
        .unwrap();
    daily_flow(&url, &work.path().join("ca"), &base);
}

/// Aceptar el certificado concreto: se lee del servidor, se fija su clave
/// pública y git deja de verificar la cadena solo mientras la clave sea esa.
#[test]
fn https_with_a_pinned_certificate() {
    let Some(server) = GitHttpServer::start_tls("ana", "s3creto") else {
        eprintln!("sin git http-backend: test saltado");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (askpass, _) = start_askpass(|prompt, _| {
        Some(match SavedKind::of(prompt)? {
            SavedKind::Username { .. } => "ana".to_owned(),
            _ => "s3creto".to_owned(),
        })
    });
    let base = cli(work.path(), home.path(), &askpass);
    let url = server.url();
    let host = url.trim_end_matches("repo.git");

    let cert = freekraken_askpass::fetch_certificate(host).unwrap();
    assert_eq!(cert.server, host);
    assert!(cert.pin.starts_with("sha256//"), "{}", cert.pin);
    assert_eq!(cert.fingerprint.len(), 95);
    // Es el certificado de prueba del servidor.
    let der = {
        use rustls::pki_types::CertificateDer;
        use rustls::pki_types::pem::PemObject as _;
        CertificateDer::pem_slice_iter(TEST_CERT_PEM.as_bytes())
            .next()
            .unwrap()
            .unwrap()
    };
    assert_eq!(freekraken_askpass::fingerprint(&der), cert.fingerprint);

    // En la sesión, con la clave fijada.
    let session = freekraken_git_cli::pinned_session_config(host, &cert.pin)
        .into_iter()
        .fold(base.clone(), |git, (k, v)| git.with_config(k, v));
    clone_into(&url, &work.path().join("temporal"), &session).unwrap();

    // Otra clave (un certificado distinto): git corta y se reconoce.
    let wrong = freekraken_git_cli::pinned_session_config(
        host,
        "sha256//AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    )
    .into_iter()
    .fold(base.clone(), |git, (k, v)| git.with_config(k, v));
    let err = clone_into(&url, &work.path().join("otra"), &wrong)
        .unwrap_err()
        .to_string();
    assert!(freekraken_git_cli::pinned_key_mismatch(&err), "{err}");
    assert_eq!(certificate_failure(&err).as_deref(), Some(host));

    // Para siempre, en la configuración global; volver a verificar lo quita.
    base.pin_server_certificate(host, &cert.pin).unwrap();
    assert_eq!(
        base.pinned_certificate(host).as_deref(),
        Some(cert.pin.as_str())
    );
    assert_eq!(base.unverified_servers(), [host]);
    daily_flow(&url, &work.path().join("fijado"), &base);
    base.set_server_verification(host, true).unwrap();
    assert_eq!(base.pinned_certificate(host), None);
    assert!(base.unverified_servers().is_empty());
}

#[test]
fn ssh_with_passphrase_and_unknown_host() {
    let Some(ssh) = SshServer::start(Some("s3creta-ssh")) else {
        eprintln!("sin OpenSSH (sshd, ssh-keygen): test saltado");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let remote = freekraken_test_support::TestRepo::bare();
    let (askpass, asked) = start_askpass(|prompt, kind| match kind {
        // El host aún no está en known_hosts.
        PromptKind::Confirm => Some("yes".to_owned()),
        _ if matches!(SavedKind::of(prompt), Some(SavedKind::Passphrase { .. })) => {
            Some("s3creta-ssh".to_owned())
        }
        _ => None,
    });
    let base = cli(work.path(), home.path(), &askpass)
        .with_env("GIT_SSH_COMMAND", ssh.ssh_command(true))
        .with_env("GIT_SSH_VARIANT", "ssh");

    daily_flow(&ssh.url(remote.path()), work.path(), &base);

    let asked = asked.lock().unwrap().clone();
    // La primera conexión pregunta por el host; luego ya es conocido.
    let confirms = asked
        .iter()
        .filter(|(_, kind)| *kind == PromptKind::Confirm)
        .count();
    assert_eq!(confirms, 1, "{asked:?}");
    let key = ssh.client_key().display().to_string();
    assert!(
        asked
            .iter()
            .any(|(prompt, kind)| *kind == PromptKind::Secret
                && SavedKind::of(prompt) == Some(SavedKind::Passphrase { key: key.clone() })),
        "{asked:?}"
    );
}

#[test]
fn ssh_with_a_wrong_passphrase_fails() {
    let Some(ssh) = SshServer::start(Some("s3creta-ssh")) else {
        eprintln!("sin OpenSSH (sshd, ssh-keygen): test saltado");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let remote = freekraken_test_support::TestRepo::bare();
    let (askpass, _) = start_askpass(|_, kind| match kind {
        PromptKind::Confirm => Some("yes".to_owned()),
        _ => Some("otra".to_owned()),
    });
    let base = cli(work.path(), home.path(), &askpass)
        .with_env("GIT_SSH_COMMAND", ssh.ssh_command(false))
        .with_env("GIT_SSH_VARIANT", "ssh");
    let err = clone_into(&ssh.url(remote.path()), &work.path().join("x"), &base)
        .unwrap_err()
        .to_string();
    assert!(err.to_lowercase().contains("publickey"), "{err}");
}

/// Contra un proveedor real (GitHub, GitLab…), solo si se dan las variables
/// de entorno y se pide con `--run-ignored`:
///
/// - `FREEKRAKEN_E2E_HTTPS_URL`, `FREEKRAKEN_E2E_USER` y
///   `FREEKRAKEN_E2E_TOKEN`: repo de prueba por HTTPS y un token con
///   permiso de escritura (el usuario de GitLab puede ser `oauth2`).
/// - `FREEKRAKEN_E2E_SSH_URL`: el mismo repo por SSH, con la clave del
///   usuario (su `~/.ssh` y su ssh-agent).
///
/// Recorre el flujo de aceptación: clona, crea una rama `freekraken-e2e-…`,
/// edita, hace un commit parcial, lo sube, lo comprueba desde otro clon y
/// deshace el commit con el diario de refs (los cambios quedan preparados).
/// La rama remota se borra al final, también si algo falla.
///
/// En CI lo ejecuta el job opcional `e2e` (`.github/workflows/e2e.yml`)
/// cuando existen los secretos de cada proveedor.
#[test]
#[ignore = "necesita un repo de prueba y credenciales reales"]
fn real_provider_from_environment() {
    let https = std::env::var("FREEKRAKEN_E2E_HTTPS_URL").ok();
    let ssh = std::env::var("FREEKRAKEN_E2E_SSH_URL").ok();
    if https.is_none() && ssh.is_none() {
        eprintln!("sin FREEKRAKEN_E2E_HTTPS_URL ni FREEKRAKEN_E2E_SSH_URL: nada que probar");
        return;
    }
    let user = std::env::var("FREEKRAKEN_E2E_USER").unwrap_or_default();
    let token = std::env::var("FREEKRAKEN_E2E_TOKEN").unwrap_or_default();
    let (askpass, _) = start_askpass(move |prompt, _| match SavedKind::of(prompt)? {
        SavedKind::Username { .. } => Some(user.clone()),
        SavedKind::Password { .. } => Some(token.clone()),
        SavedKind::Passphrase { .. } => None,
    });
    for url in https.into_iter().chain(ssh) {
        let work = tempfile::tempdir().unwrap();
        let global = work.path().join("gitconfig");
        std::fs::write(&global, "").unwrap();
        // Sin cambiar HOME: por SSH se usan las claves del usuario.
        let base = askpass.env().into_iter().fold(
            GitCli::new(work.path())
                .without_trash()
                .with_env("GIT_CONFIG_NOSYSTEM", "1")
                .with_env("GIT_CONFIG_GLOBAL", &global)
                .with_env("GIT_AUTHOR_NAME", "FreeKraken E2E")
                .with_env("GIT_AUTHOR_EMAIL", "e2e@freekraken.invalid")
                .with_env("GIT_COMMITTER_NAME", "FreeKraken E2E")
                .with_env("GIT_COMMITTER_EMAIL", "e2e@freekraken.invalid"),
            |git, (key, value)| git.with_env(key, value),
        );
        let branch = format!(
            "freekraken-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        );
        let first = work.path().join("primero");
        clone_into(&url, &first, &base).unwrap();
        let git = base.at(first.clone());
        git.create_branch(&branch, "HEAD", true).unwrap();
        // Borra la rama remota al salir, aunque una aserción falle.
        let _cleanup = RemoteBranchGuard {
            git: git.clone(),
            branch: branch.clone(),
        };
        let before = git.ref_state().unwrap();
        std::fs::write(first.join("freekraken-e2e.txt"), &branch).unwrap();
        std::fs::write(first.join("borrador.txt"), "sin commitear\n").unwrap();
        git.stage(&[PathBuf::from("freekraken-e2e.txt")]).unwrap();
        git.commit(&CommitOptions {
            message: format!("Prueba de FreeKraken ({branch})"),
            ..CommitOptions::default()
        })
        .unwrap();
        push(&git, &branch).unwrap();
        let after = git.ref_state().unwrap();

        let second = work.path().join("segundo");
        clone_into(&url, &second, &base).unwrap();
        let other = base.at(second.clone());
        other.checkout(&branch, false, LocalChanges::Keep).unwrap();
        assert_eq!(
            std::fs::read_to_string(second.join("freekraken-e2e.txt")).unwrap(),
            branch
        );
        assert!(!second.join("borrador.txt").exists());

        // Deshacer el commit: la rama vuelve atrás y el archivo sigue
        // preparado, sin perder el borrador.
        git.restore_refs(&after, &before).unwrap();
        assert_eq!(git.ref_state().unwrap().head, before.head);
        let staged = git.run(&["diff", "--cached", "--name-only"], None).unwrap();
        assert_eq!(staged.stdout.trim(), "freekraken-e2e.txt");
        assert!(first.join("borrador.txt").exists());
    }
}

/// Borra la rama de prueba del remoto al soltarse.
struct RemoteBranchGuard {
    git: GitCli,
    branch: String,
}

impl Drop for RemoteBranchGuard {
    fn drop(&mut self) {
        let result = self.git.delete_remote_branch(
            "origin",
            &self.branch,
            &AtomicBool::new(false),
            &mut no_progress,
        );
        if let Err(err) = result {
            eprintln!("no se pudo borrar la rama {}: {err}", self.branch);
        }
    }
}
