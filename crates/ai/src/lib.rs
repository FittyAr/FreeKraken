//! Asistente de IA con clave propia (Fase 5).
//!
//! Llama a la API del proveedor que elija el usuario con un cliente HTTP
//! bloqueante, pensado para hilos de fondo. Solo se envía lo que la acción
//! necesita (el diff y los mensajes de commit) y únicamente cuando el
//! usuario la lanza. La clave vive en el llavero del sistema ([`KeyStore`]).

mod anthropic;
mod keys;
mod openai;
pub mod prompts;
mod redact;

pub use keys::{KeyStore, KeyringKeys, MemoryKeys};
pub use redact::{
    Redacted, files_with_secrets, has_secret, is_sensitive_file, omit_sensitive_files,
    redact_secrets,
};

use std::time::Duration;

/// Modelo por defecto con la API de Anthropic.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-opus-5-5";
/// Tope del texto que se envía; por encima se pide reducir la selección en
/// vez de recortar en silencio.
pub const MAX_INPUT_BYTES: usize = 400_000;

const TIMEOUT: Duration = Duration::from_secs(180);
/// Reintentos ante límites de uso, errores del servidor o de red.
const RETRIES: u32 = 2;

/// Proveedor de la API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// API de mensajes de Anthropic.
    Anthropic,
    /// API de chat de `OpenAI`.
    OpenAi,
    /// Gemini de Google, por su API compatible con la de chat de `OpenAI`.
    Gemini,
    /// Azure `OpenAI`: el recurso propio (`https://<recurso>.openai.azure.com`)
    /// y como modelo el nombre del despliegue.
    AzureOpenAi,
    /// API de chat compatible con `OpenAI` (servidores locales incluidos:
    /// Ollama, LM Studio, `OpenRouter`…).
    OpenAiCompatible,
}

/// URL base de la API de `OpenAI`.
const OPENAI_BASE: &str = "https://api.openai.com/v1";
/// URL base de la API de Gemini compatible con la de `OpenAI`.
const GEMINI_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/openai";

impl Provider {
    /// Nombre de la entrada del llavero para la clave.
    #[must_use]
    pub fn key_name(self) -> &'static str {
        match self {
            Self::Anthropic => "ai-anthropic",
            Self::OpenAi => "ai-openai",
            Self::Gemini => "ai-gemini",
            Self::AzureOpenAi => "ai-azure-openai",
            Self::OpenAiCompatible => "ai-openai-compatible",
        }
    }

    /// Identificador corto (registro de uso).
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
            Self::AzureOpenAi => "azure_openai",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }

    /// Si la API exige clave (los servidores locales suelen no pedirla).
    #[must_use]
    pub fn requires_key(self) -> bool {
        !matches!(self, Self::OpenAiCompatible)
    }

    /// Si hay que indicar la URL de la API (no tiene una fija).
    #[must_use]
    pub fn requires_base_url(self) -> bool {
        matches!(self, Self::AzureOpenAi | Self::OpenAiCompatible)
    }

    /// URL fija de la API, si la tiene.
    fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some(OPENAI_BASE),
            Self::Gemini => Some(GEMINI_BASE),
            Self::Anthropic | Self::AzureOpenAi | Self::OpenAiCompatible => None,
        }
    }
}

/// Configuración resuelta de una llamada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub provider: Provider,
    pub model: String,
    pub base_url: Option<String>,
}

impl Config {
    /// Completa los valores por defecto y comprueba que no falte nada.
    pub fn resolve(
        provider: Provider,
        model: Option<&str>,
        base_url: Option<&str>,
    ) -> Result<Self> {
        let clean = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let base_url = clean(base_url).or_else(|| provider.default_base_url().map(str::to_owned));
        let model = match (provider, clean(model)) {
            (_, Some(model)) => model,
            (Provider::Anthropic, None) => DEFAULT_ANTHROPIC_MODEL.to_owned(),
            (_, None) => return Err(AiError::MissingModel),
        };
        if provider.requires_base_url() && base_url.is_none() {
            return Err(AiError::MissingBaseUrl);
        }
        Ok(Self {
            provider,
            model,
            base_url,
        })
    }
}

/// Petición de texto: instrucciones de sistema y contenido del usuario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub system: String,
    pub user: String,
}

impl Request {
    /// Añade las instrucciones propias del usuario al final de las de
    /// sistema (sin sustituirlas: el formato de la respuesta sigue
    /// mandando).
    #[must_use]
    pub fn with_instructions(mut self, instructions: Option<&str>) -> Self {
        if let Some(extra) = instructions.map(str::trim).filter(|i| !i.is_empty()) {
            self.system.push_str(
                "\n\nAdditional instructions from the user (follow them unless they \
                 contradict the required output format):\n",
            );
            self.system.push_str(extra);
        }
        self
    }

    /// Bytes que se enviarán.
    #[must_use]
    pub fn size(&self) -> usize {
        self.system.len() + self.user.len()
    }
}

/// Errores del asistente.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AiError {
    #[error("no hay clave de API guardada")]
    MissingKey,
    #[error("falta el modelo")]
    MissingModel,
    #[error("falta la URL de la API")]
    MissingBaseUrl,
    #[error("el texto a enviar ocupa {bytes} bytes; el máximo es {max}")]
    TooLarge { bytes: usize, max: usize },
    #[error("no hay nada que enviar")]
    NothingToSend,
    #[error("la clave de API no es válida")]
    Unauthorized,
    #[error("límite de uso alcanzado; prueba más tarde")]
    RateLimited,
    #[error("el modelo rechazó la petición{}", .0.as_deref().map_or_else(String::new, |c| format!(" ({c})")))]
    Refused(Option<String>),
    #[error("respuesta vacía")]
    Empty,
    #[error("error de red: {0}")]
    Network(String),
    #[error("respuesta no válida: {0}")]
    Parse(String),
    #[error("error {code}: {message}")]
    Status { code: u16, message: String },
    #[error("llavero: {0}")]
    Keyring(String),
}

impl AiError {
    /// Si vale la pena reintentar.
    fn retryable(&self) -> bool {
        match self {
            Self::RateLimited | Self::Network(_) => true,
            Self::Status { code, .. } => *code >= 500,
            _ => false,
        }
    }
}

pub type Result<T> = std::result::Result<T, AiError>;

fn agent(url: &str) -> ureq::Agent {
    let config = freekraken_net::config(url)
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::new_with_config(config)
}

/// Respuesta HTTP ya leída.
struct Reply {
    status: u16,
    retry_after: Option<u64>,
    body: String,
}

fn read_reply(
    result: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Reply> {
    let mut response = result.map_err(|err| AiError::Network(err.to_string()))?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok());
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|err| AiError::Network(err.to_string()))?;
    Ok(Reply {
        status,
        retry_after,
        body,
    })
}

/// Mensaje de error de la API (`{"error": {"message": …}}` en ambos
/// proveedores).
fn error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.chars().take(200).collect())
}

/// Traduce los códigos HTTP de error comunes.
fn status_error(status: u16, body: &str) -> AiError {
    match status {
        401 => AiError::Unauthorized,
        429 => AiError::RateLimited,
        code => AiError::Status {
            code,
            message: error_message(body),
        },
    }
}

/// Envía `request` al proveedor y devuelve el texto de la respuesta.
///
/// Bloquea: llamar desde un hilo de fondo.
pub fn complete(config: &Config, key: Option<&str>, request: &Request) -> Result<String> {
    let size = request.size();
    if request.user.trim().is_empty() {
        return Err(AiError::NothingToSend);
    }
    if size > MAX_INPUT_BYTES {
        return Err(AiError::TooLarge {
            bytes: size,
            max: MAX_INPUT_BYTES,
        });
    }
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    if config.provider.requires_key() && key.is_none() {
        return Err(AiError::MissingKey);
    }
    let mut attempt = 0;
    loop {
        let sent = match config.provider {
            Provider::Anthropic => anthropic::send(config, key.unwrap_or_default(), request),
            _ => openai::send(config, key, request),
        };
        let (result, wait) = match sent {
            Ok(reply) => {
                let parsed = match config.provider {
                    Provider::Anthropic => anthropic::parse(&reply),
                    _ => openai::parse(&reply),
                };
                (parsed, reply.retry_after)
            }
            Err(err) => (Err(err), None),
        };
        match result {
            Err(err) if err.retryable() && attempt < RETRIES => {
                attempt += 1;
                std::thread::sleep(backoff(attempt, wait));
            }
            other => return other,
        }
    }
}

/// Espera antes del reintento `attempt` (1, 2…), con `retry-after` si llega.
fn backoff(attempt: u32, retry_after: Option<u64>) -> Duration {
    retry_after.map_or_else(
        || Duration::from_secs(u64::from(attempt)),
        |secs| Duration::from_secs(secs.min(10)),
    )
}

/// Nombre en inglés del idioma de la interfaz, para pedir la respuesta en él.
#[must_use]
pub fn language_name(locale: &str) -> &'static str {
    match locale.split(['-', '_']).next().unwrap_or_default() {
        "en" => "English",
        "pt" => "Portuguese",
        "fr" => "French",
        "de" => "German",
        "it" => "Italian",
        _ => "Spanish",
    }
}

#[cfg(test)]
mod tests;
