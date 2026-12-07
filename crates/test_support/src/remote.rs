//! Remotos de prueba de verdad: un servidor HTTP (o HTTPS con un
//! certificado autofirmado) con autenticación básica delante de
//! `git http-backend`, y un `sshd` efímero que solo acepta una clave.
//!
//! Sirven para probar push, fetch y las preguntas de credenciales sin
//! cuentas reales. Si falta `git http-backend`, `sshd` o `ssh-keygen`, el
//! constructor devuelve `None` y el test se salta.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Certificado autofirmado de `localhost` (ver `fixtures/README.md`).
pub const TEST_CERT_PEM: &str = include_str!("../fixtures/server.crt");
const TEST_KEY_PEM: &str = include_str!("../fixtures/server.key");

/// Servidor de repos por HTTP con usuario y contraseña.
pub struct GitHttpServer {
    base: String,
    /// Peticiones rechazadas por falta de credenciales o por ser malas.
    unauthorized: Arc<AtomicUsize>,
    _root: tempfile::TempDir,
}

impl std::fmt::Debug for GitHttpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHttpServer")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl GitHttpServer {
    /// Sirve por HTTP un repo bare vacío llamado `repo.git` que exige
    /// `user`/`password`.
    pub fn start(user: &str, password: &str) -> Option<Self> {
        Self::start_inner(user, password, false)
    }

    /// Igual, por HTTPS con el certificado autofirmado de prueba.
    pub fn start_tls(user: &str, password: &str) -> Option<Self> {
        Self::start_inner(user, password, true)
    }

    fn start_inner(user: &str, password: &str, tls: bool) -> Option<Self> {
        let backend = http_backend()?;
        let root = tempfile::tempdir().ok()?;
        let bare_repo = root.path().join("repo.git");
        let status = Command::new("git")
            .args(["init", "--bare", "--quiet", "--initial-branch=main"])
            .arg(&bare_repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_device())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let status = Command::new("git")
            .current_dir(&bare_repo)
            .args(["config", "http.receivepack", "true"])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_device())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }

        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        let scheme = if tls { "https" } else { "http" };
        // Por HTTPS se usa el nombre del certificado.
        let host = if tls { "localhost" } else { "127.0.0.1" };
        let base = format!("{scheme}://{host}:{port}");
        let expected = format!(
            "Basic {}",
            base64_encode(format!("{user}:{password}").as_bytes())
        );
        let unauthorized = Arc::new(AtomicUsize::new(0));
        let tls_config = if tls { Some(tls_config()?) } else { None };
        let context = Arc::new(ServeContext {
            backend,
            project_root: root.path().to_path_buf(),
            expected,
            user: user.to_owned(),
            unauthorized: unauthorized.clone(),
        });
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let context = context.clone();
                let tls_config = tls_config.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                    let result = match tls_config {
                        Some(config) => rustls::ServerConnection::new(config)
                            .map_err(std::io::Error::other)
                            .and_then(|conn| {
                                serve(&context, rustls::StreamOwned::new(conn, stream))
                            }),
                        None => serve(&context, stream),
                    };
                    // Un cliente que corta (certificado rechazado) no es un fallo.
                    drop(result);
                });
            }
        });
        Some(Self {
            base,
            unauthorized,
            _root: root,
        })
    }

    /// URL del repo servido.
    pub fn url(&self) -> String {
        format!("{}/repo.git", self.base)
    }

    /// Peticiones respondidas con 401.
    pub fn unauthorized(&self) -> usize {
        self.unauthorized.load(Ordering::SeqCst)
    }
}

struct ServeContext {
    backend: PathBuf,
    project_root: PathBuf,
    expected: String,
    user: String,
    unauthorized: Arc<AtomicUsize>,
}

fn tls_config() -> Option<Arc<rustls::ServerConfig>> {
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(TEST_CERT_PEM.as_bytes())
            .collect::<Result<_, _>>()
            .ok()?;
    let key = PrivateKeyDer::from_pem_slice(TEST_KEY_PEM.as_bytes()).ok()?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .ok()?;
    Some(Arc::new(config))
}

/// Atiende una petición: comprueba la autenticación y pasa la petición a
/// `git http-backend` como CGI.
fn serve(context: &ServeContext, stream: impl Read + Write) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((key, value)) = header.split_once(':') {
            headers.push((key.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let body = read_body(
        &mut reader,
        header("content-length"),
        header("transfer-encoding"),
    )?;

    if header("authorization") != Some(context.expected.as_str()) {
        context.unauthorized.fetch_add(1, Ordering::SeqCst);
        let response = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"git\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        reader.get_mut().write_all(response.as_bytes())?;
        return reader.get_mut().flush();
    }

    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let mut cmd = Command::new(&context.backend);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device())
        .env("GIT_PROJECT_ROOT", &context.project_root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", &method)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("REMOTE_USER", &context.user)
        .env("REMOTE_ADDR", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(value) = header("content-type") {
        cmd.env("CONTENT_TYPE", value);
    }
    if let Some(value) = header("content-encoding") {
        cmd.env("HTTP_CONTENT_ENCODING", value);
    }
    if let Some(value) = header("git-protocol") {
        cmd.env("GIT_PROTOCOL", value);
    }
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&body)?;
    }
    let output = child.wait_with_output()?;

    // Cabeceras CGI, línea en blanco y cuerpo.
    let out = output.stdout;
    let split = find(&out, b"\r\n\r\n")
        .map(|ix| (ix, 4))
        .or_else(|| find(&out, b"\n\n").map(|ix| (ix, 2)));
    let (head, payload) = match split {
        Some((ix, len)) => (&out[..ix], &out[ix + len..]),
        None => (&out[..0], &out[..]),
    };
    let mut status = "200 OK".to_owned();
    let mut response = String::new();
    for line in String::from_utf8_lossy(head).lines() {
        match line.split_once(':') {
            Some((key, value)) if key.eq_ignore_ascii_case("status") => {
                value.trim().clone_into(&mut status);
            }
            Some(_) => {
                response.push_str(line.trim_end());
                response.push_str("\r\n");
            }
            None => {}
        }
    }
    let head = format!(
        "HTTP/1.1 {status}\r\n{response}Content-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let stream = reader.get_mut();
    stream.write_all(head.as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

fn read_body(
    reader: &mut impl BufRead,
    length: Option<&str>,
    encoding: Option<&str>,
) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    if encoding.is_some_and(|e| e.eq_ignore_ascii_case("chunked")) {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size)?;
            let size = usize::from_str_radix(size.trim().split(';').next().unwrap_or("0"), 16)
                .map_err(std::io::Error::other)?;
            if size == 0 {
                let mut end = String::new();
                reader.read_line(&mut end)?;
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf)?;
        }
    } else if let Some(length) = length.and_then(|l| l.parse::<usize>().ok()) {
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    }
    Ok(body)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// Ruta de `git http-backend` (en `git --exec-path`).
fn http_backend() -> Option<PathBuf> {
    let output = Command::new("git").arg("--exec-path").output().ok()?;
    let exec = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let name = if cfg!(windows) {
        "git-http-backend.exe"
    } else {
        "git-http-backend"
    };
    let path = exec.join(name);
    path.is_file().then_some(path)
}

/// `sshd` efímero en un puerto de loopback que acepta una sola clave del
/// usuario actual.
pub struct SshServer {
    child: Child,
    port: u16,
    user: String,
    dir: tempfile::TempDir,
}

impl std::fmt::Debug for SshServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshServer")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl SshServer {
    /// Arranca `sshd` con una clave de cliente nueva, protegida con
    /// `passphrase` si se da. `None` si no hay OpenSSH (o no arranca).
    pub fn start(passphrase: Option<&str>) -> Option<Self> {
        let sshd = find_program("sshd", &["/usr/sbin/sshd", "/usr/bin/sshd"])?;
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()?;
        let dir = tempfile::tempdir().ok()?;
        let keygen = |path: &Path, pass: &str| {
            Command::new("ssh-keygen")
                .args([
                    "-q",
                    "-t",
                    "ed25519",
                    "-N",
                    pass,
                    "-C",
                    "freekraken-test",
                    "-f",
                ])
                .arg(path)
                .stdin(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let host_key = dir.path().join("host_ed25519");
        let client_key = dir.path().join("client_ed25519");
        if !keygen(&host_key, "") || !keygen(&client_key, passphrase.unwrap_or("")) {
            return None;
        }
        let public = std::fs::read_to_string(client_key.with_extension("pub")).ok()?;
        std::fs::write(dir.path().join("authorized_keys"), public).ok()?;

        let port = TcpListener::bind("127.0.0.1:0")
            .ok()?
            .local_addr()
            .ok()?
            .port();
        let config = dir.path().join("sshd_config");
        let d = dir.path().display();
        std::fs::write(
            &config,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {d}/host_ed25519\nPidFile {d}/sshd.pid\n\
                 AuthorizedKeysFile {d}/authorized_keys\nStrictModes no\nPasswordAuthentication no\n\
                 KbdInteractiveAuthentication no\nPubkeyAuthentication yes\nAllowUsers {user}\n\
                 AcceptEnv GIT_PROTOCOL\nLogLevel ERROR\n"
            ),
        )
        .ok()?;
        let child = Command::new(&sshd)
            .args(["-D", "-e", "-f"])
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut server = Self {
            child,
            port,
            user,
            dir,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if Instant::now() > deadline || server.child.try_wait().ok().flatten().is_some() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(server)
    }

    /// URL `ssh://` de un repo de esta máquina.
    pub fn url(&self, repo: &Path) -> String {
        let path = repo.display().to_string().replace('\\', "/");
        let path = if path.starts_with('/') {
            path
        } else {
            format!("/{path}")
        };
        format!("ssh://{}@127.0.0.1:{}{path}", self.user, self.port)
    }

    /// Ruta de la clave privada del cliente.
    pub fn client_key(&self) -> PathBuf {
        self.dir.path().join("client_ed25519")
    }

    /// Valor de `GIT_SSH_COMMAND`: la clave de prueba, sin la
    /// configuración ni el agente del usuario y con un `known_hosts`
    /// propio. Con `ask_host`, ssh pregunta si confiar en el host la
    /// primera vez (por askpass); si no, lo acepta solo.
    pub fn ssh_command(&self, ask_host: bool) -> String {
        let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\\', "/"));
        format!(
            "ssh -F {null} -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=no \
             -o UserKnownHostsFile={known} -o GlobalKnownHostsFile={null} \
             -o StrictHostKeyChecking={strict} -i {key}",
            null = null_device(),
            known = quote(&self.dir.path().join("known_hosts")),
            strict = if ask_host { "ask" } else { "accept-new" },
            key = quote(&self.client_key()),
        )
    }
}

impl Drop for SshServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Programa en el `PATH` o en una de las rutas dadas (absoluta: `sshd` lo
/// exige para volver a ejecutarse).
fn find_program(name: &str, fallbacks: &[&str]) -> Option<PathBuf> {
    let from_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
    });
    from_path.or_else(|| {
        fallbacks
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
    })
}
