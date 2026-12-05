//! Argumentos de la línea de comandos y enlaces `freekraken://`.
//!
//! - `freekraken://open?path=/ruta/al/repo` abre un repo.
//! - `freekraken://clone?url=https://…` abre el diálogo de clonado con la
//!   URL (nunca clona sin confirmar).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Lo que se pide a la app desde fuera.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Abrir una carpeta en una pestaña.
    Open(PathBuf),
    /// Preparar el clonado de una URL.
    Clone(String),
    /// Solo traer la ventana al frente.
    Focus,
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
        "open" => Some(Request::Open(PathBuf::from(param("path")?))),
        "clone" => {
            let target = param("url")?;
            // Solo protocolos de git conocidos: nada de `file://` ni `ext::`.
            let allowed = ["https://", "http://", "ssh://", "git@"]
                .iter()
                .any(|p| target.starts_with(p));
            allowed.then_some(Request::Clone(target))
        }
        "focus" => Some(Request::Focus),
        _ => None,
    }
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
            Some(Request::Clone("https://example.com/a/b.git".into()))
        );
        assert_eq!(parse_link("freekraken://focus"), Some(Request::Focus));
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
