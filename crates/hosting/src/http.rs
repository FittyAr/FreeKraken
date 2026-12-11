//! Cliente JSON mínimo sobre `ureq` con la autenticación de cada proveedor.

use std::fmt::Write as _;
use std::time::Duration;

use base64::Engine as _;
use freekraken_net::Client;
use serde_json::Value;

use crate::{HostError, Result};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Tope de páginas al listar, para no recorrer historiales enormes.
const MAX_PAGES: usize = 10;

/// Cómo se presenta el token.
#[derive(Debug, Clone)]
pub(crate) enum Auth {
    /// `Authorization: Bearer …`.
    Bearer(String),
    /// `Authorization: token …` (Gitea/Forgejo).
    Token(String),
    /// `PRIVATE-TOKEN: …` (tokens personales de GitLab).
    PrivateToken(String),
    /// Usuario y contraseña de aplicación (Bitbucket) o PAT con usuario
    /// vacío (Azure DevOps).
    Basic(String, String),
    /// Sin cabecera: la autenticación va en la consulta (Trello).
    None,
}

/// Paginación de los listados.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Paging {
    /// Cabecera `Link: <…>; rel="next"`.
    Link,
    /// Cabecera `Link` y elementos en `items` (búsqueda de GitHub).
    LinkItems,
    /// Campo `next` del cuerpo y elementos en `values` (Bitbucket).
    BodyNext,
    /// Elementos en `value`, sin más páginas (Azure DevOps).
    Value,
    /// Elementos en `values`, con `isLastPage` y `nextPageStart` para pedir
    /// la siguiente con `start` (Bitbucket Data Center).
    Start,
}

pub(crate) struct Http {
    client: Client,
    base: String,
    auth: Auth,
}

/// Mensaje de error de la API, si lo trae.
fn error_message(body: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return body.chars().take(200).collect();
    };
    let main = ["message", "error_description", "error", "errorMessage"]
        .iter()
        .find_map(|key| v.get(key).map(error_texts).filter(|t| !t.is_empty()))
        .unwrap_or_default();
    // «Validation Failed» no dice nada: lo concreto va en `errors`.
    let mut texts = main;
    for detail in v.get("errors").map_or_default(error_texts) {
        if !texts.contains(&detail) {
            texts.push(detail);
        }
    }
    if texts.is_empty() {
        return body.chars().take(200).collect();
    }
    texts.join(" · ").chars().take(400).collect()
}

/// Textos de un error: una frase, una lista, un objeto con `message`, uno de
/// GitHub con `field` y `code`, o los de GitLab (`campo: [motivos]`).
fn error_texts(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => vec![text.trim().to_owned()],
        Value::Array(list) => list.iter().flat_map(error_texts).collect(),
        Value::Object(fields) => {
            if let Some(message) = fields.get("message") {
                return error_texts(message);
            }
            let text = |key: &str| fields.get(key).and_then(Value::as_str);
            if let (Some(field), Some(code)) = (text("field"), text("code")) {
                return vec![format!("{field}: {code}")];
            }
            fields
                .iter()
                .filter(|(_, reasons)| reasons.is_array())
                .map(|(field, reasons)| format!("{field}: {}", error_texts(reasons).join(", ")))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Dirección para autorizar el token de una cabecera
/// `X-GitHub-SSO: required; url=…`.
fn sso_url(header: &str) -> Option<String> {
    header
        .split(';')
        .find_map(|part| part.trim().strip_prefix("url="))
        .map(str::to_owned)
}

/// Scopes que pide la operación cuando el token no tiene ninguno de ellos
/// (cabeceras `X-Accepted-OAuth-Scopes` y `X-OAuth-Scopes` de GitHub).
fn missing_scopes(accepted: Option<&str>, granted: Option<&str>) -> Option<String> {
    let split = |text: &str| -> Vec<String> {
        text.split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let accepted = split(accepted?);
    // Sin `X-OAuth-Scopes` no es un token OAuth clásico: no se sabe.
    let granted = split(granted?);
    if accepted.is_empty() {
        return None;
    }
    // Un scope «padre» incluye a sus hijos (`repo` cubre `repo:status`).
    let covered = |need: &String| {
        granted.iter().any(|g| {
            g == need
                || need
                    .strip_prefix(g.as_str())
                    .is_some_and(|r| r.starts_with(':'))
        })
    };
    (!accepted.iter().any(covered)).then(|| accepted.join(", "))
}

/// URL siguiente de una cabecera `Link`.
fn next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params.contains("rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned()
        })
    })
}

impl Http {
    pub(crate) fn new(base: impl Into<String>, auth: Auth) -> Self {
        Self {
            client: Client::new(|config| {
                config
                    .timeout_global(Some(TIMEOUT))
                    .http_status_as_error(false)
                    .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
                    .build()
            }),
            base: base.into().trim_end_matches('/').to_owned(),
            auth,
        }
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_owned()
        } else {
            format!("{}/{}", self.base, path.trim_start_matches('/'))
        }
    }

    fn authorize<B>(&self, req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        let req = req.header("Accept", "application/json");
        match &self.auth {
            Auth::Bearer(token) => req.header("Authorization", format!("Bearer {token}")),
            Auth::Token(token) => req.header("Authorization", format!("token {token}")),
            Auth::PrivateToken(token) => req.header("PRIVATE-TOKEN", token.as_str()),
            Auth::None => req,
            Auth::Basic(user, pass) => {
                let raw =
                    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                req.header("Authorization", format!("Basic {raw}"))
            }
        }
    }

    /// Ejecuta la petición y devuelve el JSON y la cabecera `Link`.
    fn finish(
        result: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<(Value, Option<String>)> {
        Self::finish_with(result, "link")
    }

    /// Como [`Http::finish`], devolviendo la cabecera `extra` en vez de
    /// `Link`.
    fn finish_with(
        result: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        extra: &str,
    ) -> Result<(Value, Option<String>)> {
        let mut response = result.map_err(|err| HostError::Network(err.to_string()))?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let link = header(extra);
        let sso = header("x-github-sso");
        let scopes = (header("x-accepted-oauth-scopes"), header("x-oauth-scopes"));
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|err| HostError::Network(err.to_string()))?;
        match status {
            200..=299 => {
                let value = if body.trim().is_empty() {
                    Value::Null
                } else {
                    serde_json::from_str(&body).map_err(|err| HostError::Parse(err.to_string()))?
                };
                Ok((value, link))
            }
            403 if sso.as_deref().is_some_and(|s| s.starts_with("required")) => {
                Err(HostError::SsoRequired(sso.as_deref().and_then(sso_url)))
            }
            403 | 404 if missing_scopes(scopes.0.as_deref(), scopes.1.as_deref()).is_some() => {
                Err(HostError::MissingScopes(
                    missing_scopes(scopes.0.as_deref(), scopes.1.as_deref()).unwrap_or_default(),
                ))
            }
            403 if body.contains("insufficient_scope") => Err(HostError::MissingScopes(
                serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v.opt_string("/scope"))
                    .unwrap_or_default(),
            )),
            401 | 403 if body.contains("credentials") || status == 401 => {
                Err(HostError::Unauthorized)
            }
            404 => Err(HostError::NotFound),
            code => Err(HostError::Status {
                code,
                message: error_message(&body),
            }),
        }
    }

    pub(crate) fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let url = self.url(path);
        let mut req = self.authorize(self.client.agent(&url).get(url));
        for (key, value) in query {
            req = req.query(*key, *value);
        }
        Self::finish(req.call()).map(|(value, _)| value)
    }

    /// GET que devuelve también la cabecera `name` de la respuesta.
    pub(crate) fn get_with_header(
        &self,
        path: &str,
        query: &[(&str, &str)],
        name: &str,
    ) -> Result<(Value, Option<String>)> {
        let url = self.url(path);
        let mut req = self.authorize(self.client.agent(&url).get(url));
        for (key, value) in query {
            req = req.query(*key, *value);
        }
        Self::finish_with(req.call(), name)
    }

    /// GET de todas las páginas de un listado.
    pub(crate) fn get_all(
        &self,
        path: &str,
        query: &[(&str, &str)],
        paging: Paging,
    ) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut next = Some(self.url(path));
        let mut first = true;
        // Siguiente `start` en la paginación de Bitbucket Data Center.
        let mut start: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else { break };
            let mut req = self.authorize(self.client.agent(&url).get(url));
            if first || matches!(paging, Paging::Start) {
                for (key, value) in query {
                    req = req.query(*key, *value);
                }
                first = false;
            }
            if let Some(start) = start.take() {
                req = req.query("start", start);
            }
            let (value, link) = Self::finish(req.call())?;
            match paging {
                Paging::Link => {
                    if let Value::Array(page) = value {
                        items.extend(page);
                    }
                    next = link.as_deref().and_then(next_link);
                }
                Paging::LinkItems => {
                    if let Some(Value::Array(page)) = value.get("items") {
                        items.extend(page.iter().cloned());
                    }
                    next = link.as_deref().and_then(next_link);
                }
                Paging::BodyNext => {
                    next = value.get("next").and_then(Value::as_str).map(str::to_owned);
                    if let Some(Value::Array(page)) = value.get("values") {
                        items.extend(page.iter().cloned());
                    }
                }
                Paging::Value => {
                    if let Some(Value::Array(page)) = value.get("value") {
                        items.extend(page.iter().cloned());
                    }
                }
                Paging::Start => {
                    if let Some(Value::Array(page)) = value.get("values") {
                        items.extend(page.iter().cloned());
                    }
                    let last = value
                        .get("isLastPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    start = value
                        .get("nextPageStart")
                        .and_then(Value::as_u64)
                        .filter(|_| !last)
                        .map(|n| n.to_string());
                    if start.is_some() {
                        next = Some(self.url(path));
                    }
                }
            }
        }
        Ok(items)
    }

    /// POST, PUT, PATCH o DELETE con cuerpo JSON (o sin cuerpo con `Value::Null`).
    pub(crate) fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value> {
        self.send_as(method, path, body, "application/json")
    }

    /// Como [`Http::send`], con otro tipo de contenido para el cuerpo
    /// (`application/json-patch+json` en los work items de Azure DevOps).
    pub(crate) fn send_as(
        &self,
        method: &str,
        path: &str,
        body: &Value,
        content_type: &str,
    ) -> Result<Value> {
        let url = self.url(path);
        let agent = self.client.agent(&url);
        let req = match method {
            "PUT" => agent.put(url),
            "PATCH" => agent.patch(url),
            // Algunas API piden el detalle de lo que se quita en el cuerpo.
            "DELETE" => agent.delete(url).force_send_body(),
            _ => agent.post(url),
        };
        let req = self.authorize(req);
        let result = if body.is_null() {
            req.send_empty()
        } else {
            req.content_type(content_type).send(body.to_string())
        };
        Self::finish(result).map(|(value, _)| value)
    }
}

/// Acceso cómodo a campos de un JSON.
pub(crate) trait Json {
    fn str_at(&self, path: &str) -> Option<&str>;
    fn string(&self, path: &str) -> String {
        self.str_at(path).unwrap_or_default().to_owned()
    }
    fn opt_string(&self, path: &str) -> Option<String> {
        self.str_at(path)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
    fn u64_at(&self, path: &str) -> Option<u64>;
    fn bool_at(&self, path: &str) -> bool;
    fn list(&self, path: &str) -> Vec<&Value>;
}

impl Json for Value {
    fn str_at(&self, path: &str) -> Option<&str> {
        self.pointer(path).and_then(Value::as_str)
    }
    fn u64_at(&self, path: &str) -> Option<u64> {
        self.pointer(path).and_then(Value::as_u64)
    }
    fn bool_at(&self, path: &str) -> bool {
        self.pointer(path).and_then(Value::as_bool).unwrap_or(false)
    }
    fn list(&self, path: &str) -> Vec<&Value> {
        self.pointer(path)
            .and_then(Value::as_array)
            .map_or_default(|a| a.iter().collect())
    }
}

/// Codifica un segmento de ruta (`grupo/proyecto` → `grupo%2Fproyecto`).
pub(crate) fn encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_headers_and_segments() {
        let header = r#"<https://api.example.com/x?page=2>; rel="next", <https://api.example.com/x?page=5>; rel="last""#;
        assert_eq!(
            next_link(header).as_deref(),
            Some("https://api.example.com/x?page=2")
        );
        assert_eq!(next_link(r#"<https://a/x?page=1>; rel="prev""#), None);
        assert_eq!(
            encode_segment("grupo/sub proyecto"),
            "grupo%2Fsub%20proyecto"
        );
        assert_eq!(
            error_message(r#"{"message":"Bad credentials"}"#),
            "Bad credentials"
        );
        assert_eq!(
            error_message(r#"{"error":{"message":"No existe"}}"#),
            "No existe"
        );
    }

    #[test]
    fn sso_and_missing_scopes_are_read_from_the_headers() {
        assert_eq!(
            sso_url("required; url=https://github.com/orgs/x/sso?authorization_request=1")
                .as_deref(),
            Some("https://github.com/orgs/x/sso?authorization_request=1")
        );
        assert_eq!(sso_url("partial-results; organizations=1"), None);
        assert_eq!(
            missing_scopes(Some("repo, workflow"), Some("read:org")),
            Some("repo, workflow".to_owned())
        );
        assert_eq!(
            missing_scopes(Some("repo:status"), Some("repo, read:org")),
            None
        );
        assert_eq!(missing_scopes(Some(""), Some("repo")), None);
        assert_eq!(missing_scopes(Some("repo"), None), None);
    }

    #[test]
    fn errors_say_what_is_wrong() {
        for (body, expected) in [
            (r#"{"message":"Not Found"}"#, "Not Found"),
            // GitHub.
            (
                r#"{"message":"Validation Failed","errors":[{"resource":"PullRequest","field":"base","code":"invalid"}]}"#,
                "Validation Failed · base: invalid",
            ),
            (
                r#"{"message":"Validation Failed","errors":[{"message":"No commits between main and x"}]}"#,
                "Validation Failed · No commits between main and x",
            ),
            // GitLab.
            (
                r#"{"message":["Branch already exists"]}"#,
                "Branch already exists",
            ),
            (
                r#"{"message":{"target_branch":["can't be blank"]}}"#,
                "target_branch: can't be blank",
            ),
            // Bitbucket y Bitbucket Data Center.
            (r#"{"type":"error","error":{"message":"Malo"}}"#, "Malo"),
            (
                r#"{"errors":[{"context":null,"message":"El usuario no existe"}]}"#,
                "El usuario no existe",
            ),
            ("<html>", "<html>"),
            (r#"{"otra":1}"#, r#"{"otra":1}"#),
        ] {
            assert_eq!(error_message(body), expected, "{body}");
        }
    }
}
