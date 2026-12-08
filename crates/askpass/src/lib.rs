//! Askpass: preguntas de credenciales de `git` y `ssh` respondidas por la
//! ventana de FreeKraken.
//!
//! Git y ssh ejecutan el programa de `GIT_ASKPASS`/`SSH_ASKPASS` con la
//! pregunta como argumento y leen la respuesta de su salida estándar. Ese
//! programa es el propio ejecutable de FreeKraken: al arrancar con
//! [`ENV_ADDR`] definido se comporta como cliente ([`client_main`]), conecta
//! por TCP de loopback con la app, envía la pregunta junto a un token
//! aleatorio y escribe la respuesta. La app ([`AskpassServer`]) solo atiende
//! a quien presenta el token.
//!
//! Si el usuario tiene un credential helper configurado, git le pasa la
//! credencial aprobada. Si no, la app puede guardar las respuestas en el
//! llavero del sistema con [`SavedCredentials`]. El mismo ejecutable hace
//! también de credential helper ([`helper`]): da a git lo que la app ya
//! sabe sin preguntar y le hace olvidar lo que el servidor rechaza.

mod certificate;
pub mod helper;
mod saved;

pub use certificate::{
    CertificateError, ServerCertificate, describe, fetch_certificate, fingerprint,
};
pub use saved::{
    KeyringError, KeyringSecrets, MemorySecrets, SavedCredentials, SavedKind, SecretStore,
};

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

/// Dirección del servidor para el cliente.
pub const ENV_ADDR: &str = "FREEKRAKEN_ASKPASS";
/// Token que el cliente presenta al servidor.
pub const ENV_TOKEN: &str = "FREEKRAKEN_ASKPASS_TOKEN";

/// Tamaño máximo de una pregunta o una respuesta.
const MAX_MESSAGE: u64 = 16 * 1024;

/// Tipo de pregunta, deducido del texto de git o ssh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// Usuario u otro dato visible.
    Text,
    /// Contraseña, token o passphrase: se escribe oculto.
    Secret,
    /// Pregunta de sí o no (host desconocido de ssh).
    Confirm,
}

impl PromptKind {
    pub fn of(prompt: &str) -> Self {
        let lower = prompt.to_lowercase();
        if lower.contains("yes/no") || lower.contains("(yes/no") {
            PromptKind::Confirm
        } else if lower.starts_with("username") || asks_https_username(prompt) {
            PromptKind::Text
        } else {
            PromptKind::Secret
        }
    }
}

/// Pregunta del usuario de HTTPS de git en cualquier idioma: la URL entre
/// comillas no lleva usuario (en la de la contraseña, sí).
fn asks_https_username(prompt: &str) -> bool {
    let Some((_, rest)) = prompt.split_once('\'') else {
        return false;
    };
    let url = rest.split('\'').next().unwrap_or_default();
    let Some(after) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    !after.split('/').next().unwrap_or_default().contains('@')
}

/// Para qué se hace una pregunta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Purpose {
    /// De git o ssh (askpass): con lo guardado o, si no, con un diálogo.
    #[default]
    Ask,
    /// Del credential helper (`get`): solo lo que ya se sabe, nunca un
    /// diálogo.
    Lookup,
    /// Del credential helper (`erase`): el servidor rechazó esta respuesta
    /// y hay que olvidarla.
    Reject,
}

impl Purpose {
    /// Marca al principio del mensaje (las preguntas de askpass no llevan).
    fn marker(self) -> Option<&'static str> {
        match self {
            Purpose::Ask => None,
            Purpose::Lookup => Some("\u{1}lookup\n"),
            Purpose::Reject => Some("\u{1}reject\n"),
        }
    }

    /// Separa la marca del resto de la pregunta.
    fn split(message: &str) -> (Self, &str) {
        for purpose in [Purpose::Lookup, Purpose::Reject] {
            if let Some(rest) = purpose.marker().and_then(|m| message.strip_prefix(m)) {
                return (purpose, rest);
            }
        }
        (Purpose::Ask, message)
    }
}

/// Pregunta pendiente. Se responde con `Some(texto)` o se cancela con `None`.
#[derive(Debug)]
pub struct Request {
    pub prompt: String,
    pub kind: PromptKind,
    pub purpose: Purpose,
    reply: SyncSender<Option<String>>,
}

impl Request {
    /// Pregunta sin servidor detrás, para probar la UI: devuelve también el
    /// extremo por el que llega la respuesta.
    #[doc(hidden)]
    pub fn detached(
        prompt: impl Into<String>,
        kind: PromptKind,
    ) -> (Self, std::sync::mpsc::Receiver<Option<String>>) {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        let request = Self {
            prompt: prompt.into(),
            kind,
            purpose: Purpose::Ask,
            reply,
        };
        (request, rx)
    }

    /// Como [`Request::detached`], con otro propósito.
    #[doc(hidden)]
    pub fn detached_for(
        purpose: Purpose,
        prompt: impl Into<String>,
    ) -> (Self, std::sync::mpsc::Receiver<Option<String>>) {
        let prompt = prompt.into();
        let (mut request, rx) = Self::detached(prompt.clone(), PromptKind::of(&prompt));
        request.purpose = purpose;
        (request, rx)
    }

    pub fn answer(self, answer: Option<String>) {
        let _ = self.reply.send(answer);
    }
}

/// Servidor que recibe las preguntas de los procesos `git` y `ssh`.
#[derive(Debug)]
pub struct AskpassServer {
    addr: SocketAddr,
    token: String,
    program: std::path::PathBuf,
}

impl AskpassServer {
    /// Escucha en un puerto libre de loopback. `on_request` se llama desde
    /// un hilo de fondo por cada pregunta; debe hacerla llegar a la UI y
    /// responderla tarde o temprano (si se suelta sin responder, cuenta
    /// como cancelada).
    pub fn start(
        program: std::path::PathBuf,
        on_request: impl Fn(Request) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let token = random_token()?;
        let expected = token.clone();
        let on_request = std::sync::Arc::new(on_request);
        std::thread::Builder::new()
            .name("askpass".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let expected = expected.clone();
                    let on_request = on_request.clone();
                    let _ = std::thread::Builder::new()
                        .name("askpass-request".into())
                        .spawn(move || {
                            if let Err(err) = serve(stream, &expected, &*on_request) {
                                tracing::debug!(%err, "petición de askpass descartada");
                            }
                        });
                }
            })?;
        Ok(Self {
            addr,
            token,
            program,
        })
    }

    /// Variables para cada proceso `git`: git y ssh preguntan a la app.
    pub fn env(&self) -> Vec<(String, String)> {
        let program = self.program.display().to_string();
        vec![
            ("GIT_ASKPASS".into(), program.clone()),
            ("SSH_ASKPASS".into(), program),
            ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
            (ENV_ADDR.into(), self.addr.to_string()),
            (ENV_TOKEN.into(), self.token.clone()),
        ]
    }
}

fn random_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(bytes.iter().fold(String::with_capacity(64), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    }))
}

/// Mensaje del cliente: token, salto de línea y pregunta.
fn serve(
    mut stream: TcpStream,
    expected: &str,
    on_request: &(dyn Fn(Request) + Send + Sync),
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut message = String::new();
    (&mut stream)
        .take(MAX_MESSAGE)
        .read_to_string(&mut message)?;
    let Some((token, message)) = message.split_once('\n') else {
        return Err(std::io::Error::other("mensaje sin token"));
    };
    if !constant_time_eq(token.as_bytes(), expected.as_bytes()) {
        return Err(std::io::Error::other("token no válido"));
    }
    let (purpose, prompt) = Purpose::split(message);
    let (reply, answer) = sync_channel(1);
    on_request(Request {
        prompt: prompt.to_owned(),
        kind: PromptKind::of(prompt),
        purpose,
        reply,
    });
    let response = wait(&answer);
    stream.write_all(&encode(response.as_deref()))?;
    Ok(())
}

fn wait(answer: &Receiver<Option<String>>) -> Option<String> {
    answer.recv().ok().flatten()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Respuesta: `1` y el texto, o `0` si se canceló.
fn encode(answer: Option<&str>) -> Vec<u8> {
    match answer {
        Some(text) => [b"1".as_slice(), text.as_bytes()].concat(),
        None => b"0".to_vec(),
    }
}

fn decode(bytes: &[u8]) -> Option<String> {
    match bytes.split_first() {
        Some((b'1', rest)) => Some(String::from_utf8_lossy(rest).into_owned()),
        _ => None,
    }
}

/// Pregunta al servidor de `addr` y devuelve la respuesta.
pub fn ask(addr: &str, token: &str, prompt: &str) -> std::io::Result<Option<String>> {
    ask_with(addr, token, Purpose::Ask, prompt)
}

/// Como [`ask`], con un propósito (consultas del credential helper).
pub fn ask_with(
    addr: &str,
    token: &str,
    purpose: Purpose,
    prompt: &str,
) -> std::io::Result<Option<String>> {
    let mut stream = TcpStream::connect(addr)?;
    stream.write_all(token.as_bytes())?;
    stream.write_all(b"\n")?;
    if let Some(marker) = purpose.marker() {
        stream.write_all(marker.as_bytes())?;
    }
    stream.write_all(prompt.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut response = Vec::new();
    stream.take(MAX_MESSAGE).read_to_end(&mut response)?;
    Ok(decode(&response))
}

/// Si el proceso se lanzó como askpass, responde la pregunta y devuelve el
/// código de salida; si no, `None` y la app arranca normalmente.
pub fn client_main() -> Option<i32> {
    let addr = std::env::var(ENV_ADDR).ok()?;
    let token = std::env::var(ENV_TOKEN).unwrap_or_default();
    let mut args = std::env::args().skip(1);
    let prompt = args.next().unwrap_or_default();
    // Lanzado como credential helper (`… --git-credential get`).
    if prompt == helper::HELPER_ARG {
        return Some(
            match args.next().as_deref().and_then(helper::HelperAction::parse) {
                Some(action) => helper::run(&addr, &token, action),
                None => 0,
            },
        );
    }
    match ask(&addr, &token, &prompt) {
        Ok(Some(answer)) => {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{answer}");
            Some(0)
        }
        Ok(None) | Err(_) => Some(1),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use pretty_assertions::assert_eq;

    fn server(answer: Option<&'static str>) -> AskpassServer {
        AskpassServer::start("freekraken".into(), move |request| {
            assert_eq!(request.kind, PromptKind::Secret);
            request.answer(answer.map(str::to_owned));
        })
        .unwrap()
    }

    fn var<'a>(env: &'a [(String, String)], key: &str) -> &'a str {
        &env.iter().find(|(k, _)| k == key).unwrap().1
    }

    #[test]
    fn answers_reach_the_client_only_with_the_token() {
        let server = server(Some("s3creto"));
        let env = server.env();
        let addr = var(&env, ENV_ADDR);
        let token = var(&env, ENV_TOKEN);
        assert_eq!(
            ask(addr, token, "Password for 'https://x@example.com': ").unwrap(),
            Some("s3creto".to_owned())
        );
        assert_eq!(ask(addr, "otro", "Password: ").unwrap(), None);
    }

    #[test]
    fn helper_queries_carry_their_purpose() {
        let server = AskpassServer::start("freekraken".into(), |request| {
            let answer = match request.purpose {
                Purpose::Lookup => Some(format!("guardado: {}", request.prompt)),
                Purpose::Reject => None,
                Purpose::Ask => Some("diálogo".to_owned()),
            };
            request.answer(answer);
        })
        .unwrap();
        let env = server.env();
        let (addr, token) = (var(&env, ENV_ADDR), var(&env, ENV_TOKEN));
        let prompt = "Username for 'https://git.test': ";
        assert_eq!(
            ask_with(addr, token, Purpose::Lookup, prompt).unwrap(),
            Some(format!("guardado: {prompt}"))
        );
        assert_eq!(
            ask_with(addr, token, Purpose::Reject, prompt).unwrap(),
            None
        );
        assert_eq!(
            ask(addr, token, prompt).unwrap().as_deref(),
            Some("diálogo")
        );
    }

    #[test]
    fn cancelling_returns_nothing() {
        let server = server(None);
        let env = server.env();
        assert_eq!(
            ask(var(&env, ENV_ADDR), var(&env, ENV_TOKEN), "Passphrase: ").unwrap(),
            None
        );
    }

    #[test]
    fn prompt_kinds() {
        assert_eq!(
            PromptKind::of("Username for 'https://github.com': "),
            PromptKind::Text
        );
        assert_eq!(
            PromptKind::of("Usuario para 'https://github.com': "),
            PromptKind::Text
        );
        assert_eq!(
            PromptKind::of("Contraseña para 'https://ana@github.com': "),
            PromptKind::Secret
        );
        assert_eq!(
            PromptKind::of("Enter passphrase for key '/home/a/.ssh/id_ed25519': "),
            PromptKind::Secret
        );
        assert_eq!(
            PromptKind::of("Are you sure you want to continue connecting (yes/no/[fingerprint])? "),
            PromptKind::Confirm
        );
    }
}
