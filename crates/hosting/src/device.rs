//! Inicio de sesión OAuth con el flujo de dispositivo (RFC 8628): la app
//! muestra un código, el usuario lo introduce en la web del proveedor y la
//! app recibe el token sin manejar contraseñas.

use serde_json::Value;

use crate::http::Json as _;
use crate::{HostError, ProviderKind, Result};

/// Código que el usuario debe introducir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub user_code: String,
    pub verification_uri: String,
    pub device_code: String,
    /// Segundos entre consultas.
    pub interval: u64,
}

/// Resultado de una consulta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePoll {
    Pending,
    /// Consultar más despacio.
    SlowDown,
    Token(String),
    Denied,
    Expired,
}

/// Flujo de dispositivo de un proveedor que lo admite.
#[derive(Debug, Clone)]
pub struct DeviceFlow {
    code_url: String,
    token_url: String,
    client_id: String,
    scope: &'static str,
    agent: ureq::Agent,
}

impl DeviceFlow {
    /// Flujo para `kind` en `host` con el id de aplicación OAuth
    /// registrado. `None` si el proveedor no lo admite.
    pub fn new(kind: ProviderKind, host: &str, client_id: &str) -> Option<Self> {
        let (code_url, token_url, scope) = match kind {
            ProviderKind::GitHub => (
                format!("https://{host}/login/device/code"),
                format!("https://{host}/login/oauth/access_token"),
                "repo read:org workflow",
            ),
            ProviderKind::GitLab => (
                format!("https://{host}/oauth/authorize_device"),
                format!("https://{host}/oauth/token"),
                "api",
            ),
            _ => return None,
        };
        Some(Self::with_urls(code_url, token_url, client_id, scope))
    }

    pub(crate) fn with_urls(
        code_url: String,
        token_url: String,
        client_id: &str,
        scope: &'static str,
    ) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            code_url,
            token_url,
            client_id: client_id.to_owned(),
            scope,
            agent: ureq::Agent::new_with_config(config),
        }
    }

    fn post(&self, url: &str, form: &[(&str, &str)]) -> Result<Value> {
        let mut response = self
            .agent
            .post(url)
            .header("Accept", "application/json")
            .send_form(form.iter().copied())
            .map_err(|err| HostError::Network(err.to_string()))?;
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|err| HostError::Network(err.to_string()))?;
        serde_json::from_str(&body).map_err(|err| HostError::Parse(err.to_string()))
    }

    /// Pide el código para el usuario.
    pub fn start(&self) -> Result<DeviceCode> {
        let v = self.post(
            &self.code_url,
            &[("client_id", &self.client_id), ("scope", self.scope)],
        )?;
        let device_code = v.opt_string("/device_code").ok_or_else(|| {
            HostError::Parse(v.opt_string("/error").unwrap_or_else(|| v.to_string()))
        })?;
        Ok(DeviceCode {
            user_code: v.string("/user_code"),
            verification_uri: v
                .opt_string("/verification_uri_complete")
                .unwrap_or_else(|| v.string("/verification_uri")),
            device_code,
            interval: v.u64_at("/interval").unwrap_or(5),
        })
    }

    /// Consulta si el usuario ya autorizó.
    pub fn poll(&self, code: &DeviceCode) -> Result<DevicePoll> {
        let v = self.post(
            &self.token_url,
            &[
                ("client_id", &self.client_id),
                ("device_code", &code.device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )?;
        if let Some(token) = v.opt_string("/access_token") {
            return Ok(DevicePoll::Token(token));
        }
        Ok(match v.str_at("/error") {
            Some("authorization_pending") => DevicePoll::Pending,
            Some("slow_down") => DevicePoll::SlowDown,
            Some("access_denied") => DevicePoll::Denied,
            Some("expired_token") => DevicePoll::Expired,
            other => {
                return Err(HostError::Parse(
                    other.map_or_else(|| v.to_string(), str::to_owned),
                ));
            }
        })
    }
}
