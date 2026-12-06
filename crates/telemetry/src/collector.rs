//! Servidor que recibe la telemetría y los reportes de errores.
//!
//! Se describe con un DSN al estilo de Sentry, `https://<clave>@<host>/<id>`:
//! el mismo valor sirve para los reportes de errores (protocolo de Sentry) y
//! para los eventos de uso (OTLP/HTTP en `/v1/logs`, con la clave como
//! `Authorization: Bearer`). La clave solo permite enviar datos, no leerlos.

use url::Url;

/// Destino de la telemetría.
#[derive(Clone, PartialEq, Eq)]
pub struct Collector {
    dsn: String,
    logs_url: String,
    key: String,
}

impl std::fmt::Debug for Collector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // La clave no se escribe en los logs.
        f.debug_struct("Collector")
            .field("logs_url", &self.logs_url)
            .finish_non_exhaustive()
    }
}

impl Collector {
    /// Interpreta un DSN. `None` si está vacío o no tiene clave y host.
    pub fn from_dsn(dsn: &str) -> Option<Self> {
        let dsn = dsn.trim();
        let url = Url::parse(dsn).ok()?;
        let key = url.username();
        let host = url.host_str()?;
        if key.is_empty() || !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let port = url.port().map_or_default(|p| format!(":{p}"));
        Some(Self {
            dsn: dsn.to_owned(),
            logs_url: format!("{}://{host}{port}/v1/logs", url.scheme()),
            key: key.to_owned(),
        })
    }

    /// DSN para el cliente de reportes de errores.
    pub fn dsn(&self) -> &str {
        &self.dsn
    }

    /// URL OTLP/HTTP de los logs.
    pub fn logs_url(&self) -> &str {
        &self.logs_url
    }

    /// Clave de ingesta.
    pub fn key(&self) -> &str {
        &self.key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_the_logs_endpoint_from_the_dsn() {
        let c = Collector::from_dsn(" https://atl_abc@atalaya.example.org/3 ").unwrap();
        assert_eq!(c.dsn(), "https://atl_abc@atalaya.example.org/3");
        assert_eq!(c.logs_url(), "https://atalaya.example.org/v1/logs");
        assert_eq!(c.key(), "atl_abc");

        let local = Collector::from_dsn("http://atl_x@127.0.0.1:4318/1").unwrap();
        assert_eq!(local.logs_url(), "http://127.0.0.1:4318/v1/logs");
    }

    #[test]
    fn rejects_incomplete_dsns() {
        assert_eq!(Collector::from_dsn(""), None);
        assert_eq!(Collector::from_dsn("https://atalaya.example.org/3"), None);
        assert_eq!(Collector::from_dsn("ftp://k@host/1"), None);
    }

    #[test]
    fn debug_hides_the_key() {
        let c = Collector::from_dsn("https://atl_secret@h/1").unwrap();
        assert!(!format!("{c:?}").contains("atl_secret"));
    }
}
