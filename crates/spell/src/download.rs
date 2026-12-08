//! Descarga de diccionarios Hunspell desde la app.
//!
//! La app no incluye diccionarios: en Windows, sin los del sistema, el
//! corrector no tiene con qué trabajar. Se ofrecen los del repositorio de
//! diccionarios de `LibreOffice`, fijados en un commit concreto (no en
//! `master`): así los SHA-256 de la tabla siguen valiendo aunque el
//! repositorio cambie, y no se acepta cualquier contenido. Para ofrecer
//! versiones más nuevas hay que mover [`SOURCE_COMMIT`] y recalcular la
//! tabla (lo comprueba el test ignorado `offered_hashes_match_the_source`).
//!
//! Los diccionarios son datos que el usuario descarga para su uso, no
//! dependencias del proyecto; cada uno tiene su licencia, que la interfaz
//! muestra antes de descargar.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::DictionaryFile;

/// Commit del repositorio de diccionarios del que salen los archivos.
pub const SOURCE_COMMIT: &str = "79195b017e6d70151337856c59e7d13d311d6630";

/// Base de las descargas (`<base>/<ruta>.aff`).
pub fn default_base_url() -> String {
    format!("https://raw.githubusercontent.com/LibreOffice/dictionaries/{SOURCE_COMMIT}")
}

/// Un archivo de la tabla: su tamaño y su SHA-256 esperados.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pinned {
    pub size: u64,
    pub sha256: &'static str,
}

/// Diccionario que se ofrece descargar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offered {
    /// Nombre con el que se guarda (`es_ES` → `es_ES.aff` y `es_ES.dic`).
    pub id: &'static str,
    /// Ruta en el repositorio, sin extensión (`es/es_ES`).
    pub path: &'static str,
    /// Es el que se propone para su idioma (`es` → `es_ES`).
    pub default_for_language: bool,
    /// Licencia, como la declara el diccionario.
    pub license: &'static str,
    /// La licencia es permisiva (no exige compartir cambios).
    pub permissive: bool,
    /// Archivo del repositorio con la licencia y los autores.
    pub license_file: &'static str,
    pub aff: Pinned,
    pub dic: Pinned,
}

impl Offered {
    /// Idioma sin región (`es_AR` → `es`).
    pub fn language(&self) -> &'static str {
        self.id.split('_').next().unwrap_or(self.id)
    }

    /// Bytes a descargar.
    pub fn size(&self) -> u64 {
        self.aff.size + self.dic.size
    }

    /// Página con el texto de la licencia, en el mismo commit.
    pub fn license_url(&self) -> String {
        format!(
            "https://github.com/LibreOffice/dictionaries/blob/{SOURCE_COMMIT}/{}",
            self.license_file
        )
    }

    /// Ya está en `dir` con el contenido esperado (mismo tamaño; el hash se
    /// comprobó al descargarlo).
    pub fn installed_in(&self, dir: &Path) -> bool {
        let size = |ext: &str| std::fs::metadata(dir.join(format!("{}.{ext}", self.id))).ok();
        size("aff").is_some_and(|m| m.len() == self.aff.size)
            && size("dic").is_some_and(|m| m.len() == self.dic.size)
    }
}

const fn pinned(size: u64, sha256: &'static str) -> Pinned {
    Pinned { size, sha256 }
}

/// Diccionarios que se ofrecen, ordenados por su nombre.
pub const OFFERED: &[Offered] = &[
    Offered {
        id: "ca",
        path: "ca/dictionaries/ca",
        default_for_language: true,
        license: "LGPL-2.1-or-later OR GPL-2.0-or-later",
        permissive: false,
        license_file: "ca/LICENSES-en.txt",
        aff: pinned(
            52_471,
            "abcca353b16af2d91be51d68899f47e5076a47489d08f696717fbac44074ddb8",
        ),
        dic: pinned(
            3_086_130,
            "4838bb46776f5d82a3823aa7abb17cd00b9dc0c301d1b6d002e1ab6558fa07ca",
        ),
    },
    Offered {
        id: "de_DE",
        path: "de/de_DE_frami",
        default_for_language: true,
        license: "GPL-2.0 OR GPL-3.0",
        permissive: false,
        license_file: "de/README_de_DE_frami.txt",
        aff: pinned(
            19_067,
            "646bf3333ac69c23e9d794533ee5241d6f755c359e8fe10a648f87613743d594",
        ),
        dic: pinned(
            4_356_903,
            "4ca3c958b0e5545910999bc246f668840bf8ede3df8e5e6790d05edd5a586c38",
        ),
    },
    Offered {
        id: "en_GB",
        path: "en/en_GB",
        default_for_language: false,
        license: "LGPL",
        permissive: false,
        license_file: "en/README_en_GB.txt",
        aff: pinned(
            44_158,
            "0fd6ed120ef28957847d98ba5149b117e27116cf81b5aa36208453f6755a36fd",
        ),
        dic: pinned(
            1_230_571,
            "04e90f34f5263bf26780e9c4a442e9ad16584e227af49ddd1b3b21b01df5b29c",
        ),
    },
    Offered {
        id: "en_US",
        path: "en/en_US",
        default_for_language: true,
        license: "SCOWL (MIT-like) AND BSD",
        permissive: true,
        license_file: "en/README_en_US.txt",
        aff: pinned(
            3_205,
            "e746c882dd6f303c2c46e7452804b9201115a6942cfeb15f18f8edf774d2e24e",
        ),
        dic: pinned(
            551_762,
            "f0b1a234bd178bdd01875b2a392a9647f888b8fe879f79c52aae62c2759b3647",
        ),
    },
    Offered {
        id: "es_AR",
        path: "es/es_AR",
        default_for_language: false,
        license: "GPL-3.0-or-later OR LGPL-3.0-or-later OR MPL-1.1",
        permissive: false,
        license_file: "es/LICENSE.md",
        aff: pinned(
            171_527,
            "e9a96514295f8664db270d024c345700ccb9410a384eb71aec0fe5f0931d8c70",
        ),
        dic: pinned(
            707_817,
            "4fe3e193425bb3841ee218d36a9fc95d85b8daa8909363bdbba55a2f9f4e3d1d",
        ),
    },
    Offered {
        id: "es_ES",
        path: "es/es_ES",
        default_for_language: true,
        license: "GPL-3.0-or-later OR LGPL-3.0-or-later OR MPL-1.1",
        permissive: false,
        license_file: "es/LICENSE.md",
        aff: pinned(
            169_202,
            "e73a9bf8e1383f4986a5dc9e2fbed49371c0c61f511c626d15586bd433c1cad9",
        ),
        dic: pinned(
            715_989,
            "6975dddec3d5d2c676069537bc67b4b5f786c65c5d4cf6703a82acf779ac9ec1",
        ),
    },
    Offered {
        id: "es_MX",
        path: "es/es_MX",
        default_for_language: false,
        license: "GPL-3.0-or-later OR LGPL-3.0-or-later OR MPL-1.1",
        permissive: false,
        license_file: "es/LICENSE.md",
        aff: pinned(
            160_081,
            "d966cb748e4a688ed75ec84b50c0835ac438e5325ee4fce703a093794f9cba7e",
        ),
        dic: pinned(
            723_507,
            "44ce35af220962c68f97962776639bef271f7d90a85ba924b539a36e33315f82",
        ),
    },
    Offered {
        id: "fr_FR",
        path: "fr_FR/dictionaries/fr",
        default_for_language: true,
        license: "MPL-2.0",
        permissive: false,
        license_file: "fr_FR/dictionaries/README_dict_fr.txt",
        aff: pinned(
            199_870,
            "c176610cd5dc4846806a65ddd029f422d87978bf58f224aa44222662a16a2de5",
        ),
        dic: pinned(
            1_236_490,
            "b78a868e31dd6e373b6c3217969afb898a9acde828a5e7ef97308da42218c88c",
        ),
    },
    Offered {
        id: "it_IT",
        path: "it_IT/it_IT",
        default_for_language: true,
        license: "GPL-3.0",
        permissive: false,
        license_file: "it_IT/README_it_IT.txt",
        aff: pinned(
            70_054,
            "951afaa19272f13555b8823e8bcf9ccf78f8fe1a07835bdfb912ab3e4d537c2b",
        ),
        dic: pinned(
            1_295_083,
            "bae1e3501dcd2a923669592493b3fde6c02aae7c7aab83bf5e5b49077e73dd64",
        ),
    },
    Offered {
        id: "nl_NL",
        path: "nl_NL/nl_NL",
        default_for_language: true,
        license: "BSD-3-Clause OR CC-BY-3.0",
        permissive: true,
        license_file: "nl_NL/LICENSE.txt",
        aff: pinned(
            46_557,
            "f0233d4f721f4661cf5f4d05ed2739549322bf3b6b66764b55a38257e1e16e6f",
        ),
        dic: pinned(
            2_488_246,
            "bc28af45307700a9927ad5719184da44dfd7eed4f707b8c1477f6d8a21b586a6",
        ),
    },
    Offered {
        id: "pt_BR",
        path: "pt_BR/pt_BR",
        default_for_language: true,
        license: "LGPL-3.0 OR MPL",
        permissive: false,
        license_file: "pt_BR/README_en.txt",
        aff: pinned(
            979_792,
            "21d8ad2a769a60e17e2b5ea4ef11d4d593a58b9e2a82d642ef82d6a4c5523865",
        ),
        dic: pinned(
            4_477_695,
            "a38bfb26b68ece2834e79fe83e48d5792652970ace12db89d1b9674bf9933183",
        ),
    },
    Offered {
        id: "pt_PT",
        path: "pt_PT/pt_PT",
        default_for_language: false,
        license: "GPL-2.0-or-later OR BSD",
        permissive: false,
        license_file: "pt_PT/LICENSES.txt",
        aff: pinned(
            95_089,
            "975a209fcc892cb382fa5f34a28c391a39668661ce373ae071287809c5fcae24",
        ),
        dic: pinned(
            1_485_977,
            "e29ba2d7aa8a2ad43e9cb46ac6473064b661545c87002aea90e18899d98d3cc9",
        ),
    },
];

/// El diccionario de la tabla con ese nombre.
pub fn offered(id: &str) -> Option<&'static Offered> {
    OFFERED.iter().find(|o| o.id == id)
}

/// El que se propone para un idioma pedido (`es`, `es-AR`, `pt_PT`): la
/// variante exacta si se ofrece, si no la principal de ese idioma.
pub fn suggested_for(language: &str) -> Option<&'static Offered> {
    let wanted = language.replace('-', "_");
    let base = wanted.split('_').next().unwrap_or(&wanted).to_lowercase();
    OFFERED
        .iter()
        .find(|o| o.id.eq_ignore_ascii_case(&wanted))
        .or_else(|| {
            OFFERED
                .iter()
                .find(|o| o.default_for_language && o.language() == base)
        })
}

/// Por qué falló una descarga.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    /// No hay conexión con el servidor (sin red, DNS, proxy, tiempo).
    #[error("sin conexión con el servidor: {0}")]
    Offline(String),
    /// El servidor respondió con un error HTTP.
    #[error("el servidor respondió {0}")]
    Status(u16),
    /// El contenido no es el esperado (tamaño o SHA-256).
    #[error("el archivo {0} no coincide con el esperado")]
    Integrity(String),
    #[error("descarga cancelada")]
    Cancelled,
    #[error("no se pudo guardar el diccionario: {0}")]
    Io(#[from] std::io::Error),
    #[error("error de red: {0}")]
    Other(String),
}

impl From<ureq::Error> for DownloadError {
    fn from(err: ureq::Error) -> Self {
        match err {
            ureq::Error::StatusCode(code) => Self::Status(code),
            ureq::Error::Io(_)
            | ureq::Error::Timeout(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::ConnectProxyFailed(_) => Self::Offline(err.to_string()),
            other => Self::Other(other.to_string()),
        }
    }
}

/// Tiempo máximo para conectar y entre lecturas.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Descarga `dict` desde `base_url` a `dir` comprobando el tamaño y el
/// SHA-256 de cada archivo. Los archivos solo aparecen con su nombre final
/// cuando los dos son correctos; si algo falla no queda nada a medias.
/// `proxy`: `None`, el de las variables de entorno; `Some("")`, conexión
/// directa; si no, esa URL de proxy. `on_progress` recibe los bytes
/// recibidos y el total. Bloquea: llamarla en segundo plano.
pub fn download(
    dict: &Offered,
    base_url: &str,
    dir: &Path,
    proxy: Option<&str>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<DictionaryFile, DownloadError> {
    std::fs::create_dir_all(dir)?;
    let mut config = ureq::Agent::config_builder()
        .timeout_connect(Some(TIMEOUT))
        .timeout_recv_body(Some(TIMEOUT * 10))
        .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")));
    match proxy.map(str::trim) {
        None => {}
        Some("") => config = config.proxy(None),
        Some(url) => match ureq::Proxy::new(url) {
            Ok(proxy) => config = config.proxy(Some(proxy)),
            Err(err) => return Err(DownloadError::Offline(err.to_string())),
        },
    }
    let agent = ureq::Agent::new_with_config(config.build());
    let total = dict.size();
    let mut done = 0;
    let mut parts: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| {
        for (ext, pin) in [("aff", dict.aff), ("dic", dict.dic)] {
            let url = format!("{}/{}.{ext}", base_url.trim_end_matches('/'), dict.path);
            let part = dir.join(format!(".{}.{ext}.part", dict.id));
            let target = dir.join(format!("{}.{ext}", dict.id));
            parts.push((part.clone(), target));
            fetch_verified(&agent, &url, pin, &part, cancel, &mut |n| {
                done += n;
                on_progress(done, total);
            })
            .map_err(|err| match err {
                DownloadError::Integrity(_) => {
                    DownloadError::Integrity(format!("{}.{ext}", dict.id))
                }
                other => other,
            })?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        for (part, _) in &parts {
            let _ = std::fs::remove_file(part);
        }
        return Err(err);
    }
    for (part, target) in &parts {
        std::fs::rename(part, target)?;
    }
    Ok(DictionaryFile {
        language: dict.id.to_owned(),
        aff: dir.join(format!("{}.aff", dict.id)),
        dic: dir.join(format!("{}.dic", dict.id)),
    })
}

/// Baja `url` a `dest` y comprueba que mide y resume lo esperado.
fn fetch_verified(
    agent: &ureq::Agent,
    url: &str,
    pin: Pinned,
    dest: &Path,
    cancel: &AtomicBool,
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), DownloadError> {
    let response = agent.get(url).call()?;
    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create(dest)?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        let n = reader.read(&mut buffer).map_err(|err| {
            // Un corte a mitad de la descarga también es falta de red.
            DownloadError::Offline(err.to_string())
        })?;
        if n == 0 {
            break;
        }
        received += n as u64;
        // Más grande de lo esperado: no hace falta seguir leyendo.
        if received > pin.size {
            return Err(DownloadError::Integrity(url.to_owned()));
        }
        hasher.update(&buffer[..n]);
        file.write_all(&buffer[..n])?;
        on_chunk(n as u64);
    }
    file.sync_all()?;
    if received != pin.size || !to_hex(&hasher.finalize()).eq_ignore_ascii_case(pin.sha256) {
        return Err(DownloadError::Integrity(url.to_owned()));
    }
    Ok(())
}

/// Bytes en hexadecimal en minúsculas.
fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;

    use pretty_assertions::assert_eq;

    use super::*;

    const AFF: &[u8] = b"SET UTF-8\nTRY esianrtolcdugmphbyfvkwz\n";
    const DIC: &[u8] = b"3\nhola\nmundo\nrama\n";

    fn sha(data: &[u8]) -> &'static str {
        Box::leak(to_hex(&Sha256::digest(data)).into_boxed_str())
    }

    fn sample(dic_hash: &'static str) -> Offered {
        Offered {
            id: "xx_XX",
            path: "xx/xx_XX",
            default_for_language: true,
            license: "MIT",
            permissive: true,
            license_file: "xx/LICENSE",
            aff: pinned(AFF.len() as u64, sha(AFF)),
            dic: pinned(DIC.len() as u64, dic_hash),
        }
    }

    /// Servidor HTTP mínimo con rutas fijas; atiende `requests` peticiones.
    fn serve(routes: HashMap<&'static str, &'static [u8]>, requests: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().take(requests) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                }
                let (status, body): (&str, &[u8]) = match routes.get(path.as_str()) {
                    Some(body) => ("200 OK", body),
                    None => ("404 Not Found", b""),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        base
    }

    fn routes() -> HashMap<&'static str, &'static [u8]> {
        HashMap::from([("/xx/xx_XX.aff", AFF), ("/xx/xx_XX.dic", DIC)])
    }

    #[test]
    fn downloads_and_verifies_both_files() {
        let base = serve(routes(), 2);
        let dir = tempfile::tempdir().unwrap();
        let dict = sample(sha(DIC));
        let mut seen = Vec::new();
        let file = download(
            &dict,
            &base,
            dir.path(),
            Some(""),
            &AtomicBool::new(false),
            &mut |done, total| seen.push((done, total)),
        )
        .unwrap();
        assert_eq!(file.language, "xx_XX");
        assert_eq!(std::fs::read(&file.dic).unwrap(), DIC);
        assert_eq!(seen.last(), Some(&(dict.size(), dict.size())));
        assert!(dict.installed_in(dir.path()));
        // Lo descargado se encuentra y se carga como cualquier otro.
        let found = crate::find_dictionaries(&[dir.path().to_path_buf()]);
        let speller = crate::Speller::load(&found).unwrap();
        assert!(speller.check("mundo"));
    }

    #[test]
    fn rejects_unexpected_content_and_leaves_nothing() {
        let base = serve(routes(), 2);
        let dir = tempfile::tempdir().unwrap();
        let dict = sample(sha(b"otro contenido"));
        let err = download(
            &dict,
            &base,
            dir.path(),
            Some(""),
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(
            matches!(err, DownloadError::Integrity(ref f) if f == "xx_XX.dic"),
            "{err:?}"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn missing_file_is_a_status_error() {
        let base = serve(HashMap::from([("/xx/xx_XX.aff", AFF)]), 2);
        let dir = tempfile::tempdir().unwrap();
        let err = download(
            &sample(sha(DIC)),
            &base,
            dir.path(),
            Some(""),
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Status(404)), "{err:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn no_server_is_reported_as_offline() {
        // Un puerto que nadie escucha.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = tempfile::tempdir().unwrap();
        let err = download(
            &sample(sha(DIC)),
            &format!("http://127.0.0.1:{port}"),
            dir.path(),
            Some(""),
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Offline(_)), "{err:?}");
    }

    #[test]
    fn cancelling_stops_the_download() {
        let base = serve(routes(), 2);
        let dir = tempfile::tempdir().unwrap();
        let err = download(
            &sample(sha(DIC)),
            &base,
            dir.path(),
            Some(""),
            &AtomicBool::new(true),
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Cancelled), "{err:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn table_covers_the_main_languages() {
        for language in ["es", "en", "pt", "fr", "de", "it"] {
            let dict = suggested_for(language).unwrap();
            assert_eq!(dict.language(), language);
        }
        assert_eq!(suggested_for("es-AR").unwrap().id, "es_AR");
        assert_eq!(suggested_for("es_CL").unwrap().id, "es_ES");
        assert_eq!(suggested_for("en").unwrap().id, "en_US");
        assert!(suggested_for("xx").is_none());
        let mut ids: Vec<_> = OFFERED.iter().map(|o| o.id).collect();
        let sorted = {
            let mut s = ids.clone();
            s.sort_unstable();
            s
        };
        assert_eq!(ids, sorted);
        ids.dedup();
        assert_eq!(ids.len(), OFFERED.len());
        for dict in OFFERED {
            for pin in [dict.aff, dict.dic] {
                assert_eq!(pin.sha256.len(), 64, "{}", dict.id);
                assert!(pin.sha256.chars().all(|c| c.is_ascii_hexdigit()));
                assert!(pin.size > 0);
            }
            // Uno solo por idioma es el propuesto.
            let defaults = OFFERED
                .iter()
                .filter(|o| o.language() == dict.language() && o.default_for_language)
                .count();
            assert_eq!(defaults, 1, "{}", dict.language());
        }
    }

    /// Comprueba la tabla contra el repositorio real (usa la red):
    /// `cargo nextest run -p freekraken-spell --run-ignored all offered_hashes`.
    #[test]
    #[ignore = "usa la red"]
    fn offered_hashes_match_the_source() {
        let dir = tempfile::tempdir().unwrap();
        for dict in OFFERED {
            download(
                dict,
                &default_base_url(),
                dir.path(),
                None,
                &AtomicBool::new(false),
                &mut |_, _| {},
            )
            .unwrap_or_else(|err| panic!("{}: {err}", dict.id));
        }
    }
}
