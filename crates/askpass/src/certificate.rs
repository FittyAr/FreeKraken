//! Certificado que presenta un servidor HTTPS (AUTH-05).
//!
//! Cuando git no puede verificar el certificado de un servidor propio, la
//! app se conecta ella misma al servidor, sin verificar nada, solo para
//! leer el certificado y mostrar su huella. Si el usuario lo acepta, se
//! fija su clave pública (`http.<servidor>.pinnedPubkey`): git deja de
//! verificar la cadena de ese servidor, pero corta la conexión si el
//! certificado cambia. Así se acepta ese certificado concreto y no
//! cualquiera que presente quien intercepte la conexión.
//!
//! La conexión es directa: si git usa un proxy, el certificado que ve git
//! puede ser otro, y entonces git falla con un error de clave fijada que la
//! app explica.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest as _, Sha256};

/// Certificado leído de un servidor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCertificate {
    /// Servidor, tal como se pidió (`https://host[:puerto]/`).
    pub server: String,
    /// Huella SHA-256 del certificado, en hexadecimal con `:` (la que
    /// muestran los navegadores y `openssl x509 -fingerprint -sha256`).
    pub fingerprint: String,
    /// Clave pública fijada, como la espera git: `sha256//<base64>`.
    pub pin: String,
    /// Nombres DNS para los que vale el certificado.
    pub names: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum CertificateError {
    #[error("la dirección no es https: {0}")]
    NotHttps(String),
    #[error("no se pudo conectar: {0}")]
    Io(#[from] std::io::Error),
    #[error("error de TLS: {0}")]
    Tls(#[from] rustls::Error),
    #[error("el servidor no presentó ningún certificado")]
    NoCertificate,
}

/// Tiempo máximo para conectar y para cada lectura o escritura.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Lee el certificado que presenta `server` (`https://host[:puerto]/…`).
pub fn fetch_certificate(server: &str) -> Result<ServerCertificate, CertificateError> {
    let (host, port) =
        host_port(server).ok_or_else(|| CertificateError::NotHttps(server.into()))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let seen = Arc::new(Mutex::new(None::<Vec<u8>>));
    let verifier = Arc::new(Recorder {
        seen: seen.clone(),
        algorithms: provider.signature_verification_algorithms,
    });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let name = ServerName::try_from(host.clone())
        .map_err(|_| CertificateError::NotHttps(server.into()))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(config), name)?;

    let mut tcp = connect(&host, port)?;
    tcp.set_read_timeout(Some(TIMEOUT))?;
    tcp.set_write_timeout(Some(TIMEOUT))?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp)?;
    }
    // Cierre ordenado; el servidor puede cortar antes y da igual.
    conn.send_close_notify();
    let _ = conn.complete_io(&mut tcp);
    let _ = tcp.flush();
    let _ = tcp.read(&mut [0; 1]);

    let der = seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or(CertificateError::NoCertificate)?;
    describe(server, &der)
}

/// Conecta con la primera dirección de `host` que responda (`localhost`
/// puede resolver a IPv6 y a IPv4).
fn connect(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, host.to_owned());
    for addr in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(tcp) => return Ok(tcp),
            Err(err) => last = err,
        }
    }
    Err(last)
}

/// Huella, clave fijada y nombres de un certificado en DER.
pub fn describe(server: &str, der: &[u8]) -> Result<ServerCertificate, CertificateError> {
    let cert = CertificateDer::from(der);
    let parsed = rustls::server::ParsedCertificate::try_from(&cert)?;
    let spki = parsed.subject_public_key_info();
    let pin = format!(
        "sha256//{}",
        base64::engine::general_purpose::STANDARD.encode(Sha256::digest(spki.as_ref()))
    );
    let names = webpki_names(&cert);
    Ok(ServerCertificate {
        server: server.to_owned(),
        fingerprint: fingerprint(der),
        pin,
        names,
    })
}

/// Nombres DNS del certificado (vacío si no se pueden leer).
fn webpki_names(cert: &CertificateDer<'_>) -> Vec<String> {
    webpki::EndEntityCert::try_from(cert).map_or_else(
        |_| Vec::new(),
        |c| c.valid_dns_names().map(str::to_owned).collect(),
    )
}

/// SHA-256 en hexadecimal en mayúsculas separado por `:`.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .enumerate()
        .fold(String::with_capacity(95), |mut out, (ix, b)| {
            if ix > 0 {
                out.push(':');
            }
            let _ = write!(out, "{b:02X}");
            out
        })
}

/// Host y puerto de `https://usuario@host:puerto/ruta` (puerto 443 por
/// defecto; admite IPv6 entre corchetes).
fn host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split('/').next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => 443,
    };
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), port))
}

/// `https://host[:puerto]/`, como lo escribe git en sus errores.
#[cfg(test)]
fn server_of(host: &str, port: u16) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    if port == 443 {
        format!("https://{host}/")
    } else {
        format!("https://{host}:{port}/")
    }
}

/// Verificador que acepta cualquier certificado y guarda el del servidor.
/// Solo se usa para leerlo: por esa conexión no pasa nada más.
#[derive(Debug)]
struct Recorder {
    seen: Arc<Mutex<Option<Vec<u8>>>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Recorder {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(end_entity.to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_port_come_from_the_url() {
        assert_eq!(
            host_port("https://ana@Git.Casa.test:8443/equipo/app.git"),
            Some(("git.casa.test".into(), 8443))
        );
        assert_eq!(
            host_port("https://git.test/"),
            Some(("git.test".into(), 443))
        );
        assert_eq!(host_port("https://[::1]:9/x"), Some(("::1".into(), 9)));
        assert_eq!(host_port("http://git.test/"), None);
        assert_eq!(server_of("::1", 9), "https://[::1]:9/");
        assert_eq!(server_of("git.test", 443), "https://git.test/");
    }

    #[test]
    fn fingerprints_are_colon_separated_hex() {
        let fp = fingerprint(b"hola");
        assert_eq!(fp.len(), 32 * 3 - 1);
        assert!(fp.starts_with("B2:21:D9:DB"), "{fp}");
    }
}
