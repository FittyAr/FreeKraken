//! Argumentos de la línea de comandos y enlaces `freekraken://`.
//!
//! - `freekraken://open?path=/ruta/al/repo` (o `repo=`) abre un repo; con
//!   `branch=`, `pr=` o `file=` además selecciona la rama en el grafo, abre
//!   el PR en el panel derecho o el archivo en el editor integrado.
//! - `freekraken://clone?url=https://…&branch=…` abre el diálogo de clonado
//!   con la URL y, si se da, la rama (nunca clona sin confirmar).
//! - En la línea de comandos: `freekraken [ruta…]`, `freekraken open
//!   <ruta…>` y `freekraken clone [-b rama] <url|owner/nombre>`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Lo que se pide a la app desde fuera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Abrir una carpeta en una pestaña.
    Open(PathBuf),
    /// Abrir una carpeta y mostrar algo de ella (al menos uno de los
    /// destinos tiene valor).
    Show { path: PathBuf, target: LinkTarget },
    /// Preparar el clonado de una URL (o `owner/nombre`, que el diálogo
    /// busca en las cuentas conectadas), con la rama si se pidió.
    Clone { url: String, branch: Option<String> },
    /// Solo traer la ventana al frente.
    Focus,
}

/// Qué mostrar de un repo al abrirlo desde un enlace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkTarget {
    /// Rama (local o remota) que se selecciona en el grafo. No se hace
    /// checkout: eso lo decide el usuario.
    pub branch: Option<String>,
    /// Número del PR que se abre en el panel derecho.
    pub pr: Option<u64>,
    /// Archivo (relativo al repo) que se abre en el editor integrado.
    pub file: Option<PathBuf>,
}

impl LinkTarget {
    /// Si no pide nada.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.branch.is_none() && self.pr.is_none() && self.file.is_none()
    }
}

/// Ruta relativa dentro del repo: sin componentes `..`, raíz ni prefijo,
/// para que un enlace no abra archivos de fuera.
fn relative_file(file: &str) -> Option<PathBuf> {
    use std::path::Component;
    let path = PathBuf::from(file.trim().trim_start_matches(['/', '\\']));
    let inside = path.components().all(|c| matches!(c, Component::Normal(_)));
    (inside && path.components().next().is_some()).then_some(path)
}

/// Esquema de los enlaces.
pub const SCHEME: &str = "freekraken";

/// Interpreta un enlace `freekraken://`.
pub fn parse_link(link: &str) -> Option<Request> {
    let url = url::Url::parse(link).ok()?;
    if url.scheme() != SCHEME {
        return None;
    }
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
            .filter(|v| !v.is_empty())
    };
    match url.host_str()? {
        "open" => {
            let path = PathBuf::from(param("path").or_else(|| param("repo"))?);
            let target = LinkTarget {
                branch: param("branch")
                    .map(|b| b.trim().to_owned())
                    .filter(|b| !b.starts_with('-') && !b.chars().any(char::is_whitespace)),
                pr: param("pr").and_then(|n| n.trim().trim_start_matches('#').parse().ok()),
                file: param("file").as_deref().and_then(relative_file),
            };
            Some(if target.is_empty() {
                Request::Open(path)
            } else {
                Request::Show { path, target }
            })
        }
        "clone" => clone_request(&param("url")?, param("branch")),
        "focus" => Some(Request::Focus),
        _ => None,
    }
}

/// Petición de clonado de `target` (URL de git u `owner/nombre`) y, si se
/// da, `branch`. `None` si el destino o la rama no son válidos: solo
/// protocolos de git conocidos (nada de `file://` ni `ext::`) y ninguna
/// rama que empiece por `-` o tenga espacios.
pub fn clone_request(target: &str, branch: Option<String>) -> Option<Request> {
    let target = target.trim();
    let url_ok = ["https://", "http://", "ssh://", "git@"]
        .iter()
        .any(|p| target.starts_with(p));
    let shorthand = target.split_once('/').is_some_and(|(owner, name)| {
        let part = |s: &str| {
            !s.is_empty()
                && !s.starts_with(['-', '.'])
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        part(owner) && part(name)
    });
    let branch = branch
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty());
    let branch_ok = branch
        .as_deref()
        .is_none_or(|b| !b.starts_with('-') && !b.chars().any(char::is_whitespace));
    ((url_ok || shorthand) && branch_ok).then(|| Request::Clone {
        url: target.to_owned(),
        branch,
    })
}

/// Argumentos de la línea de comandos: rutas (relativas a `cwd`) o
/// enlaces. Sin argumentos, solo se pide traer la ventana al frente.
pub fn parse_args(args: &[String], cwd: &std::path::Path) -> Vec<Request> {
    let requests: Vec<Request> = args
        .iter()
        .filter_map(|arg| {
            if arg.starts_with(&format!("{SCHEME}:")) {
                return parse_link(arg);
            }
            let path = PathBuf::from(arg);
            Some(Request::Open(if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }))
        })
        .collect();
    if requests.is_empty() {
        vec![Request::Focus]
    } else {
        requests
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn links_open_and_clone() {
        assert_eq!(
            parse_link("freekraken://open?path=%2Fhome%2Fana%2Fweb"),
            Some(Request::Open("/home/ana/web".into()))
        );
        assert_eq!(
            parse_link("freekraken://clone?url=https%3A%2F%2Fexample.com%2Fa%2Fb.git"),
            Some(Request::Clone {
                url: "https://example.com/a/b.git".into(),
                branch: None,
            })
        );
        assert_eq!(
            parse_link("freekraken://clone?url=git%40example.com%3Aa%2Fb.git&branch=dev"),
            Some(Request::Clone {
                url: "git@example.com:a/b.git".into(),
                branch: Some("dev".into()),
            })
        );
        assert_eq!(parse_link("freekraken://focus"), Some(Request::Focus));
    }

    #[test]
    fn open_links_can_point_inside_the_repo() {
        assert_eq!(
            parse_link(
                "freekraken://open?repo=%2Fr&branch=feature%2Fx&pr=%2342&file=src%2Fmain.rs"
            ),
            Some(Request::Show {
                path: "/r".into(),
                target: LinkTarget {
                    branch: Some("feature/x".into()),
                    pr: Some(42),
                    file: Some("src/main.rs".into()),
                },
            })
        );
        // Lo que no es válido se descarta sin perder el resto.
        assert_eq!(
            parse_link(
                "freekraken://open?path=%2Fr&branch=--force&pr=x&file=..%2F..%2Fetc%2Fpasswd"
            ),
            Some(Request::Open("/r".into()))
        );
        assert_eq!(
            parse_link("freekraken://open?path=%2Fr&file=%2Fsrc%2Flib.rs"),
            Some(Request::Show {
                path: "/r".into(),
                target: LinkTarget {
                    file: Some("src/lib.rs".into()),
                    ..LinkTarget::default()
                },
            })
        );
    }

    #[test]
    fn dangerous_or_unknown_links_are_ignored() {
        assert_eq!(parse_link("freekraken://clone?url=ext::sh%20-c%20x"), None);
        assert_eq!(parse_link("freekraken://clone?url=file:///etc"), None);
        assert_eq!(parse_link("freekraken://delete?path=/"), None);
        assert_eq!(parse_link("https://open?path=/x"), None);
        assert_eq!(parse_link("freekraken://open"), None);
    }

    #[test]
    fn clone_targets_take_urls_or_owner_and_name() {
        assert_eq!(
            clone_request("ana/web", Some("main".into())),
            Some(Request::Clone {
                url: "ana/web".into(),
                branch: Some("main".into()),
            })
        );
        assert_eq!(
            clone_request("https://example.com/a.git", Some(" ".into())),
            Some(Request::Clone {
                url: "https://example.com/a.git".into(),
                branch: None,
            })
        );
        for bad in [
            "/etc/passwd",
            "ana/../x",
            "-x/y",
            "ext::sh",
            "a/b/c",
            "file:///x",
        ] {
            assert_eq!(clone_request(bad, None), None, "{bad}");
        }
        assert_eq!(
            clone_request("ana/web", Some("--upload-pack=x".into())),
            None
        );
        assert_eq!(clone_request("ana/web", Some("a b".into())), None);
    }

    #[test]
    fn arguments_mix_paths_and_links() {
        let cwd = std::path::Path::new("/trabajo");
        let args = vec![
            "repo".to_owned(),
            "freekraken://focus".to_owned(),
            "/abs".to_owned(),
        ];
        assert_eq!(
            parse_args(&args, cwd),
            vec![
                Request::Open("/trabajo/repo".into()),
                Request::Focus,
                Request::Open("/abs".into()),
            ]
        );
        assert_eq!(parse_args(&[], cwd), vec![Request::Focus]);
    }
}
