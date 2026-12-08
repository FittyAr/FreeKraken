//! Inicio de sesión OAuth con el flujo de código y redirección a loopback
//! (RFC 8252): la app abre el navegador en la página de autorización del
//! proveedor, escucha en `127.0.0.1` la vuelta con el código y lo cambia
//! por el token. Lleva PKCE (RFC 7636) y, si el proveedor lo exige, el
//! secreto del cliente.
//!
//! Es el camino de Bitbucket Cloud, que no tiene flujo de dispositivo ni
//! PKCE: su «consumer» OAuth tiene una dirección de vuelta fija (hay que
//! registrarla como `http://127.0.0.1:47813/callback`) y pide el secreto al
//! cambiar el código y al renovar. En una app de escritorio ese secreto no
//! es secreto de verdad (RFC 8252, sección 8.5): identifica a la app, no a
//! la cuenta, y lo pone quien configura la app.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::Digest as _;

use crate::device::{DeviceFlow, Grant};
use crate::http::Json as _;
use crate::refresh::RefreshInfo;
use crate::{HostError, ProviderKind, Result};

/// Puerto de la dirección de vuelta: fijo, porque Bitbucket solo acepta la
/// registrada en el «consumer». Si está ocupado se usa otro libre (vale
/// para los proveedores que admiten cualquier puerto de loopback).
pub const LOOPBACK_PORT: u16 = 47_813;
/// Ruta de la dirección de vuelta.
const CALLBACK_PATH: &str = "/callback";
/// Cada cuánto se mira si llegó la vuelta o se canceló.
const POLL: Duration = Duration::from_millis(150);

/// Flujo de código de un proveedor que lo admite.
#[derive(Debug, Clone)]
pub struct CodeFlow {
    authorize_url: String,
    token_url: String,
    client_id: String,
    client_secret: Option<String>,
    scope: Option<&'static str>,
}

/// Inicio de sesión en marcha: el navegador debe abrir `url`.
#[derive(Debug)]
pub struct PendingLogin {
    listener: TcpListener,
    redirect_uri: String,
    state: String,
    verifier: String,
    /// Página de autorización que hay que abrir en el navegador.
    pub url: String,
}

/// Texto aleatorio en base64url (sin relleno) de `bytes` bytes.
fn random_text(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|err| HostError::Network(err.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf))
}

/// Reto PKCE `S256` de `verifier`.
fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier))
}

impl CodeFlow {
    /// Flujo para `kind` en `host` con el cliente OAuth registrado. `None`
    /// si el proveedor no lo admite.
    pub fn new(
        kind: ProviderKind,
        host: &str,
        client_id: &str,
        client_secret: Option<&str>,
    ) -> Option<Self> {
        match kind {
            ProviderKind::Bitbucket if host.eq_ignore_ascii_case("bitbucket.org") => {
                Some(Self::with_urls(
                    "https://bitbucket.org/site/oauth2/authorize".to_owned(),
                    "https://bitbucket.org/site/oauth2/access_token".to_owned(),
                    client_id,
                    client_secret,
                    None,
                ))
            }
            _ => None,
        }
    }

    pub(crate) fn with_urls(
        authorize_url: String,
        token_url: String,
        client_id: &str,
        client_secret: Option<&str>,
        scope: Option<&'static str>,
    ) -> Self {
        Self {
            authorize_url,
            token_url,
            client_id: client_id.to_owned(),
            client_secret: client_secret
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            scope,
        }
    }

    /// Escucha en loopback y prepara la página de autorización.
    pub fn start(&self) -> Result<PendingLogin> {
        let listener = TcpListener::bind(("127.0.0.1", LOOPBACK_PORT))
            .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
            .map_err(|err| HostError::Network(err.to_string()))?;
        listener
            .set_nonblocking(true)
            .map_err(|err| HostError::Network(err.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|err| HostError::Network(err.to_string()))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
        let state = random_text(16)?;
        let verifier = random_text(32)?;
        let mut url = url::Url::parse(&self.authorize_url)
            .map_err(|err| HostError::Parse(err.to_string()))?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("client_id", &self.client_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("state", &state)
                .append_pair("code_challenge", &challenge(&verifier))
                .append_pair("code_challenge_method", "S256");
            if let Some(scope) = self.scope {
                query.append_pair("scope", scope);
            }
        }
        Ok(PendingLogin {
            listener,
            redirect_uri,
            state,
            verifier,
            url: url.into(),
        })
    }

    /// Espera la vuelta del navegador (hasta `timeout` o hasta que se
    /// marque `cancel`), responde con la página `done_page` y cambia el
    /// código por el token. Bloquea.
    pub fn finish(
        &self,
        login: &PendingLogin,
        done_page: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Grant> {
        let deadline = Instant::now() + timeout;
        let code = loop {
            if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                return Err(HostError::Network("sin respuesta del navegador".into()));
            }
            match login.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = Self::answer(stream, &login.state, done_page) {
                        break result?;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL);
                }
                Err(err) => return Err(HostError::Network(err.to_string())),
            }
        };
        self.exchange(&code, &login.redirect_uri, &login.verifier)
    }

    /// Atiende una petición al loopback. `None` si no es la vuelta (otra
    /// ruta, como el icono que pide el navegador).
    fn answer(stream: TcpStream, state: &str, done_page: &str) -> Option<Result<String>> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let target = line.split_whitespace().nth(1)?.to_owned();
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        let mut stream = stream;
        if path != CALLBACK_PATH {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return None;
        }
        let param = |name: &str| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        let body = format!(
            "<!doctype html><meta charset=\"utf-8\"><title>FreeKraken</title>\
             <p style=\"font-family:sans-serif;margin:3em\">{}</p>",
            escape_html(done_page)
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let result = if param("state").as_deref() != Some(state) {
            Err(HostError::Parse("estado OAuth inesperado".into()))
        } else if let Some(code) = param("code") {
            Ok(code)
        } else if param("error").as_deref() == Some("access_denied") {
            Err(HostError::Unauthorized)
        } else {
            Err(HostError::Parse(
                param("error_description")
                    .or_else(|| param("error"))
                    .unwrap_or_default(),
            ))
        };
        Some(result)
    }

    /// Cambia el código por el token.
    fn exchange(&self, code: &str, redirect_uri: &str, verifier: &str) -> Result<Grant> {
        let flow =
            DeviceFlow::with_urls(String::new(), self.token_url.clone(), &self.client_id, "");
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", self.client_id.as_str()),
            ("code_verifier", verifier),
        ];
        let basic = self
            .client_secret
            .as_deref()
            .map(|secret| (self.client_id.as_str(), secret));
        let v = flow.post_as(&self.token_url, &form, basic)?;
        Grant::from_json(&v).ok_or_else(|| {
            HostError::Parse(
                v.opt_string("/error_description")
                    .or_else(|| v.opt_string("/error"))
                    .unwrap_or_else(|| v.to_string()),
            )
        })
    }

    /// Con qué renovar el token de `grant`, si es de vida corta.
    pub fn refresh_info(&self, grant: &Grant) -> Option<RefreshInfo> {
        let info = RefreshInfo::from_grant(grant, &self.token_url, &self.client_id)?;
        Some(RefreshInfo {
            client_secret: self.client_secret.clone(),
            scope: self.scope.map(str::to_owned),
            ..info
        })
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use std::io::Read as _;
    use std::sync::Arc;

    use super::*;
    use crate::mock::MockServer;

    /// Hace de navegador: pide la dirección de vuelta y devuelve la página.
    fn browse(url: &str) -> String {
        let rest = url.strip_prefix("http://").unwrap();
        let (authority, path) = rest.split_once('/').unwrap();
        let mut stream = TcpStream::connect(authority).unwrap();
        write!(
            stream,
            "GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut page = String::new();
        stream.read_to_string(&mut page).unwrap();
        page
    }

    fn query(url: &str, name: &str) -> String {
        let parsed = url::Url::parse(url).unwrap();
        parsed
            .query_pairs()
            .find(|(k, _)| k == name)
            .unwrap()
            .1
            .into_owned()
    }

    #[test]
    fn the_code_comes_back_to_loopback_and_becomes_a_token() {
        let server = MockServer::start();
        server.route(
            "POST",
            "/token",
            200,
            r#"{"access_token":"a1","refresh_token":"r1","expires_in":7200}"#,
        );
        let flow = CodeFlow::with_urls(
            format!("{}/authorize", server.base),
            format!("{}/token", server.base),
            "cliente",
            Some("secreto"),
            None,
        );
        let login = flow.start().unwrap();
        let redirect = query(&login.url, "redirect_uri");
        assert!(redirect.starts_with("http://127.0.0.1:"));
        assert_eq!(query(&login.url, "code_challenge_method"), "S256");
        assert_eq!(
            query(&login.url, "code_challenge"),
            challenge(&login.verifier)
        );
        let state = query(&login.url, "state");
        let cancel = Arc::new(AtomicBool::new(false));
        let browser = std::thread::spawn(move || {
            // El icono no cuenta; la vuelta, sí.
            let _ = browse(&format!(
                "{}/favicon.ico",
                redirect.trim_end_matches(CALLBACK_PATH)
            ));
            browse(&format!("{redirect}?code=c0d3&state={state}"))
        });
        let grant = flow
            .finish(&login, "Listo <ya>", Duration::from_secs(10), &cancel)
            .unwrap();
        let page = browser.join().unwrap();
        assert!(page.contains("Listo &lt;ya&gt;"));
        assert_eq!(grant.access_token, "a1");
        let sent = server.requests();
        let exchange = &sent[0];
        assert!(exchange.body.contains("grant_type=authorization_code"));
        assert!(exchange.body.contains("code=c0d3"));
        assert!(exchange.body.contains("code_verifier="));
        assert_eq!(
            exchange.header("authorization"),
            Some("Basic Y2xpZW50ZTpzZWNyZXRv")
        );
        let info = flow.refresh_info(&grant).unwrap();
        assert_eq!(info.client_secret.as_deref(), Some("secreto"));
    }

    #[test]
    fn a_wrong_state_or_a_denial_is_an_error_and_cancel_stops_waiting() {
        let flow = CodeFlow::with_urls(
            "http://127.0.0.1:9/authorize".into(),
            "http://127.0.0.1:9/token".into(),
            "cliente",
            None,
            None,
        );
        let cancel = AtomicBool::new(false);
        for (params, expected) in [
            ("code=x&state=otro", None),
            (
                "error=access_denied&state={state}",
                Some(HostError::Unauthorized),
            ),
        ] {
            let login = flow.start().unwrap();
            let redirect = query(&login.url, "redirect_uri");
            let params = params.replace("{state}", &query(&login.url, "state"));
            let browser = std::thread::spawn(move || browse(&format!("{redirect}?{params}")));
            let err = flow
                .finish(&login, "", Duration::from_secs(10), &cancel)
                .unwrap_err();
            browser.join().unwrap();
            match expected {
                Some(expected) => assert_eq!(err, expected),
                None => assert!(matches!(err, HostError::Parse(_))),
            }
        }
        let login = flow.start().unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            flow.finish(&login, "", Duration::from_secs(10), &cancel),
            Err(HostError::Network(_))
        ));
        assert!(CodeFlow::new(ProviderKind::Bitbucket, "bitbucket.org", "c", None).is_some());
        assert!(CodeFlow::new(ProviderKind::GitHub, "github.com", "c", None).is_none());
    }
}
