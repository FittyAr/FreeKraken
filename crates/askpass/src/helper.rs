//! Credential helper propio (AUTH-01).
//!
//! La app registra su ejecutable como `credential.helper` de cada proceso
//! `git` que lanza. Git le pregunta antes de pedir nada (`get`), le avisa
//! si la credencial sirvió (`store`) o si el servidor la rechazó
//! (`erase`). El helper reenvía esas consultas a la app por el mismo canal
//! que el askpass:
//!
//! - `get` pide a la app lo que ya sabe (lo recordado en la sesión, el
//!   llavero, el token de la cuenta del proveedor), sin abrir nunca un
//!   diálogo. Si no sabe nada, git sigue y pregunta por el askpass.
//! - `erase` hace que la app olvide la credencial rechazada.
//! - `store` no hace nada: guardar en el llavero lo decide el usuario en el
//!   diálogo de credenciales.
//!
//! Si el usuario tiene su propio helper, git le pregunta primero a ese.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};

/// Argumento con el que git lanza el ejecutable como helper.
pub const HELPER_ARG: &str = "--git-credential";

/// Valor de `credential.helper` para el ejecutable `program`: un comando
/// de shell (git le añade la acción al final).
pub fn helper_config(program: &std::path::Path) -> String {
    let path = program.to_string_lossy().replace('\\', "/");
    format!("!'{}' {HELPER_ARG}", path.replace('\'', r"'\''"))
}

/// Si un valor de `credential.helper` es el de FreeKraken.
pub fn is_own_helper(value: &str) -> bool {
    value.contains(HELPER_ARG)
}

/// Acción que git pide al helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperAction {
    Get,
    Store,
    Erase,
}

impl HelperAction {
    pub fn parse(arg: &str) -> Option<Self> {
        match arg {
            "get" => Some(Self::Get),
            "store" => Some(Self::Store),
            "erase" => Some(Self::Erase),
            _ => None,
        }
    }
}

/// Lo que git cuenta de la credencial (`clave=valor` por línea).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialQuery {
    attributes: BTreeMap<String, String>,
}

impl CredentialQuery {
    pub fn parse(input: &str) -> Self {
        let attributes = input
            .lines()
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self { attributes }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.attributes
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    pub fn username(&self) -> Option<&str> {
        self.get("username")
    }

    /// URL como la escribe git en sus preguntas: protocolo, usuario si se
    /// da, servidor y ruta si git la manda (`credential.useHttpPath`).
    /// Solo HTTP y HTTPS: el resto no se responde.
    fn url(&self, user: Option<&str>) -> Option<String> {
        let protocol = self.get("protocol")?;
        if protocol != "https" && protocol != "http" {
            return None;
        }
        let host = self.get("host")?;
        let mut url = format!("{protocol}://");
        if let Some(user) = user {
            url.push_str(user);
            url.push('@');
        }
        url.push_str(host);
        if let Some(path) = self.get("path") {
            url.push('/');
            url.push_str(path);
        }
        Some(url)
    }

    /// Pregunta de usuario que git haría para esta credencial.
    pub fn username_prompt(&self) -> Option<String> {
        Some(format!("Username for '{}': ", self.url(None)?))
    }

    /// Pregunta de contraseña que git haría para `user`.
    pub fn password_prompt(&self, user: &str) -> Option<String> {
        Some(format!("Password for '{}': ", self.url(Some(user))?))
    }
}

/// Respuesta de `get` para git: lo que se sabe, en `clave=valor`.
pub fn format_answer(username: Option<&str>, password: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(username) = username {
        out.push_str("username=");
        out.push_str(username);
        out.push('\n');
        if let Some(password) = password {
            out.push_str("password=");
            out.push_str(password);
            out.push('\n');
        }
    }
    out
}

/// Atiende a git como helper: consulta a la app de `addr` y escribe la
/// respuesta. Cualquier fallo se trata como «no sé nada».
pub(crate) fn run(addr: &str, token: &str, action: HelperAction) -> i32 {
    let mut input = String::new();
    // Git cierra la entrada al terminar los atributos.
    let _ = std::io::stdin().take(64 * 1024).read_to_string(&mut input);
    let query = CredentialQuery::parse(&input);
    match action {
        HelperAction::Store => {}
        HelperAction::Get => {
            let lookup = |prompt: Option<String>| {
                prompt.and_then(|p| {
                    crate::ask_with(addr, token, crate::Purpose::Lookup, &p)
                        .ok()
                        .flatten()
                })
            };
            let username = query
                .username()
                .map(str::to_owned)
                .or_else(|| lookup(query.username_prompt()));
            let password = username
                .as_deref()
                .and_then(|user| lookup(query.password_prompt(user)));
            let mut out = std::io::stdout().lock();
            let _ =
                out.write_all(format_answer(username.as_deref(), password.as_deref()).as_bytes());
        }
        HelperAction::Erase => {
            if let Some(user) = query.username() {
                for prompt in [query.username_prompt(), query.password_prompt(user)]
                    .into_iter()
                    .flatten()
                {
                    let _ = crate::ask_with(addr, token, crate::Purpose::Reject, &prompt);
                }
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn queries_become_the_prompts_git_would_show() {
        let query = CredentialQuery::parse(
            "protocol=https\nhost=git.test:8443\nusername=ana\nwwwauth[]=Basic\n\nbasura=1\n",
        );
        assert_eq!(query.username(), Some("ana"));
        assert_eq!(
            query.username_prompt().as_deref(),
            Some("Username for 'https://git.test:8443': ")
        );
        assert_eq!(
            query.password_prompt("ana").as_deref(),
            Some("Password for 'https://ana@git.test:8443': ")
        );
        let with_path = CredentialQuery::parse("protocol=http\nhost=h\npath=org/repo.git\n");
        assert_eq!(
            with_path.password_prompt("x").as_deref(),
            Some("Password for 'http://x@h/org/repo.git': ")
        );
        // Solo HTTP(S).
        let cert = CredentialQuery::parse("protocol=cert\npath=/tmp/c.p12\n");
        assert_eq!(cert.username_prompt(), None);
    }

    #[test]
    fn answers_and_registration() {
        assert_eq!(
            format_answer(Some("ana"), Some("s3")),
            "username=ana\npassword=s3\n"
        );
        assert_eq!(format_answer(Some("ana"), None), "username=ana\n");
        assert_eq!(format_answer(None, Some("s3")), "");
        let config = helper_config(std::path::Path::new("/opt/Free Kraken/it's/freekraken"));
        assert_eq!(
            config,
            r"!'/opt/Free Kraken/it'\''s/freekraken' --git-credential"
        );
        assert!(is_own_helper(&config));
        assert!(!is_own_helper("store"));
        assert_eq!(HelperAction::parse("erase"), Some(HelperAction::Erase));
        assert_eq!(HelperAction::parse("otra"), None);
    }
}
