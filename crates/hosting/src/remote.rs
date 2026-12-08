//! De la URL de un remoto al repo en el proveedor.

use crate::ProviderKind;

/// Un repo en un proveedor, sacado de la URL de un remoto.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct RepoRef {
    pub kind: ProviderKind,
    /// Host sin puerto (`github.com`, `dev.azure.com`).
    pub host: String,
    /// Dueño: usuario, organización o grupo (`grupo/subgrupo` en GitLab,
    /// `organización/proyecto` en Azure DevOps).
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    /// `owner/name`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// Nombre del host de `authority` (`usuario@host:puerto`), sin usuario ni
/// puerto. Respeta las direcciones IPv6 entre corchetes (`[::1]:3000`).
pub fn hostname(authority: &str) -> &str {
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.starts_with('[') {
        return host.find(']').map_or(host, |end| &host[..=end]);
    }
    host.split(':').next().unwrap_or(host)
}

/// Host, puerto aparte, y ruta de una URL de remoto (https, ssh o scp).
fn split_url(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    if let Some((_, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        return Some((hostname(authority).to_owned(), path.to_owned()));
    }
    // scp: usuario@host:ruta
    let (authority, path) = url.split_once(':')?;
    if authority.contains('/') {
        return None;
    }
    let host = authority.rsplit('@').next()?;
    Some((host.to_owned(), path.to_owned()))
}

/// Interpreta la URL de un remoto. `known` da el proveedor de hosts propios
/// (instancias de empresa) que no se pueden reconocer por el nombre.
pub fn parse_remote(url: &str, known: &dyn Fn(&str) -> Option<ProviderKind>) -> Option<RepoRef> {
    let (host, path) = split_url(url)?;
    let host = host.to_ascii_lowercase();
    let kind = ProviderKind::detect(&host).or_else(|| known(&host))?;
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if kind == ProviderKind::AzureDevOps {
        return parse_azure(&host, &parts);
    }
    if kind == ProviderKind::BitbucketServer {
        return parse_bitbucket_server(host, &parts);
    }
    let (name, owner) = parts.split_last()?;
    if owner.is_empty() {
        return None;
    }
    Some(RepoRef {
        kind,
        host,
        owner: owner.join("/"),
        name: (*name).to_owned(),
    })
}

/// Bitbucket Data Center: `…/scm/CLAVE/repo` por https (con o sin ruta de
/// contexto delante) y `CLAVE/repo` por ssh. Las claves de proyecto van en
/// mayúsculas en la API; los repos personales (`~usuario`) se dejan igual.
fn parse_bitbucket_server(host: String, parts: &[&str]) -> Option<RepoRef> {
    let parts = match parts.iter().rposition(|p| *p == "scm") {
        Some(at) => &parts[at + 1..],
        None => parts,
    };
    let [owner, name] = parts else {
        return None;
    };
    let owner = if owner.starts_with('~') {
        (*owner).to_owned()
    } else {
        owner.to_ascii_uppercase()
    };
    Some(RepoRef {
        kind: ProviderKind::BitbucketServer,
        host,
        owner,
        name: (*name).to_owned(),
    })
}

/// Azure DevOps: `org/proyecto/_git/repo`, `v3/org/proyecto/repo` (ssh) o
/// `org.visualstudio.com/proyecto/_git/repo`.
fn parse_azure(host: &str, parts: &[&str]) -> Option<RepoRef> {
    let (org, project, name) = match parts {
        ["v3", org, project, name] => (*org, *project, *name),
        [org, project, "_git", name] if host == "dev.azure.com" => (*org, *project, *name),
        [project, "_git", name] => (host.strip_suffix(".visualstudio.com")?, *project, *name),
        [_collection, project, "_git", name] => {
            (host.strip_suffix(".visualstudio.com")?, *project, *name)
        }
        _ => return None,
    };
    Some(RepoRef {
        kind: ProviderKind::AzureDevOps,
        host: "dev.azure.com".to_owned(),
        owner: format!("{org}/{project}"),
        name: name.to_owned(),
    })
}
