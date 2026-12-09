//! Inicio de sesión OAuth con el flujo de dispositivo (RFC 8628): la app
//! muestra un código, el usuario lo introduce en la web del proveedor y la
//! app recibe el token sin manejar contraseñas.
//!
//! Azure DevOps (Services) no tiene flujo propio: se entra con Microsoft
//! Entra ID, que sí lo tiene, pidiendo el recurso de Azure DevOps y
//! `offline_access` (token de refresco). Hace falta registrar una
//! aplicación pública en Entra; Azure DevOps Server (instalación propia) no
//! usa Entra y sigue con token personal.

use freekraken_net::Client;
use serde_json::Value;

use crate::http::Json as _;
use crate::refresh::RefreshInfo;
use crate::{HostError, ProviderKind, Result};

/// Recurso de Azure DevOps en Microsoft Entra ID, con el token de refresco.
pub(crate) const AZURE_SCOPE: &str = "499b84ac-1321-427f-aa17-267ca6975798/.default offline_access";
/// Inquilino de Entra para cuentas de cualquier organización.
const ENTRA: &str = "https://login.microsoftonline.com/organizations/oauth2/v2.0";

/// Si `host` es Azure DevOps en la nube (no una instalación propia).
fn azure_services(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "dev.azure.com" || host.ends_with(".visualstudio.com")
}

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
    Token(Grant),
    Denied,
    Expired,
}

/// Token que entrega el proveedor. Los de vida corta traen con qué
/// renovarlos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Segundos de vida del token, si caduca.
    pub expires_in: Option<u64>,
}

impl Grant {
    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            access_token: v.opt_string("/access_token")?,
            refresh_token: v.opt_string("/refresh_token"),
            expires_in: v.u64_at("/expires_in"),
        })
    }
}

/// Flujo de dispositivo de un proveedor que lo admite.
#[derive(Debug, Clone)]
pub struct DeviceFlow {
    code_url: String,
    token_url: String,
    client_id: String,
    scope: &'static str,
    client: Client,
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
            ProviderKind::AzureDevOps if azure_services(host) => (
                format!("{ENTRA}/devicecode"),
                format!("{ENTRA}/token"),
                AZURE_SCOPE,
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
        Self {
            code_url,
            token_url,
            client_id: client_id.to_owned(),
            scope,
            client: Client::new(|config| {
                config
                    .http_status_as_error(false)
                    .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
                    .build()
            }),
        }
    }

    fn post(&self, url: &str, form: &[(&str, &str)]) -> Result<Value> {
        self.post_as(url, form, None)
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
        if let Some(grant) = Grant::from_json(&v) {
            return Ok(DevicePoll::Token(grant));
        }
        Ok(match v.str_at("/error") {
            Some("authorization_pending") => DevicePoll::Pending,
            Some("slow_down") => DevicePoll::SlowDown,
            // `authorization_declined` y `bad_verification_code` son de
            // Entra ID.
            Some("access_denied" | "authorization_declined" | "bad_verification_code") => {
                DevicePoll::Denied
            }
            Some("expired_token") => DevicePoll::Expired,
            other => {
                return Err(HostError::Parse(
                    other.map_or_else(|| v.to_string(), str::to_owned),
                ));
            }
        })
    }

    /// URL donde se renuevan los tokens.
    pub fn token_url(&self) -> &str {
        &self.token_url
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// Con qué renovar el token de `grant`, si es de vida corta. Entra ID
    /// pide también los scopes al renovar.
    pub fn refresh_info(&self, grant: &Grant) -> Option<RefreshInfo> {
        let info = RefreshInfo::from_grant(grant, &self.token_url, &self.client_id)?;
        Some(RefreshInfo {
            scope: (self.scope == AZURE_SCOPE).then(|| self.scope.to_owned()),
            ..info
        })
    }

    pub(crate) fn post_as(
        &self,
        url: &str,
        form: &[(&str, &str)],
        basic: Option<(&str, &str)>,
    ) -> Result<Value> {
        let mut request = self
            .client
            .agent(url)
            .post(url)
            .header("Accept", "application/json");
        if let Some((user, pass)) = basic {
            use base64::Engine as _;
            let raw = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
            request = request.header("Authorization", format!("Basic {raw}"));
        }
        let mut response = request
            .send_form(form.iter().copied())
            .map_err(|err| HostError::Network(err.to_string()))?;
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|err| HostError::Network(err.to_string()))?;
        serde_json::from_str(&body).map_err(|err| HostError::Parse(err.to_string()))
    }
}

/// Renueva un token de vida corta con su `refresh_token` (RFC 6749,
/// sección 6). Con secreto de cliente (Bitbucket Cloud), el cliente se
/// identifica con autenticación básica; con scope (Entra ID), se repite.
/// Bloquea.
pub fn refresh_grant(info: &RefreshInfo) -> Result<Grant> {
    let flow = DeviceFlow::with_urls(String::new(), info.token_url.clone(), &info.client_id, "");
    let mut form = vec![
        ("client_id", info.client_id.as_str()),
        ("grant_type", "refresh_token"),
        ("refresh_token", info.refresh_token.as_str()),
    ];
    if let Some(scope) = &info.scope {
        form.push(("scope", scope));
    }
    let basic = info
        .client_secret
        .as_deref()
        .map(|secret| (info.client_id.as_str(), secret));
    let v = flow.post_as(&info.token_url, &form, basic)?;
    match Grant::from_json(&v) {
        Some(grant) => Ok(grant),
        // `bad_refresh_token`, `invalid_grant`: hay que volver a entrar.
        None if v.get("error").is_some() => Err(HostError::Unauthorized),
        None => Err(HostError::Parse(v.to_string())),
    }
}
