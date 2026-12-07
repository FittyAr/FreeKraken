//! Cliente JSON mínimo sobre `ureq` con la autenticación de cada proveedor.

use std::fmt::Write as _;
use std::time::Duration;

use base64::Engine as _;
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
}

pub(crate) struct Http {
    agent: ureq::Agent,
    base: String,
    auth: Auth,
}

/// Mensaje de error de la API, si lo trae.
fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            ["message", "error_description", "error", "errorMessage"]
                .iter()
                .find_map(|key| match v.get(key) {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(Value::Object(o)) => {
                        o.get("message").and_then(Value::as_str).map(str::to_owned)
                    }
                    _ => None,
                })
        })
        .unwrap_or_else(|| body.chars().take(200).collect())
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
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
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
        let mut response = result.map_err(|err| HostError::Network(err.to_string()))?;
        let status = response.status().as_u16();
        let link = response
            .headers()
            .get("link")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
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
        let mut req = self.authorize(self.agent.get(self.url(path)));
        for (key, value) in query {
            req = req.query(*key, *value);
        }
        Self::finish(req.call()).map(|(value, _)| value)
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
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else { break };
            let mut req = self.authorize(self.agent.get(url));
            if first {
                for (key, value) in query {
                    req = req.query(*key, *value);
                }
                first = false;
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
            }
        }
        Ok(items)
    }

    /// POST, PUT o PATCH con cuerpo JSON (o sin cuerpo con `Value::Null`).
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
        let req = match method {
            "PUT" => self.agent.put(url),
            "PATCH" => self.agent.patch(url),
            _ => self.agent.post(url),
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
}
