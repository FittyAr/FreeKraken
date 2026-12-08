//! Respuestas a las preguntas de credenciales de git por HTTPS con el token
//! de una cuenta del proveedor.
//!
//! Git pregunta primero el usuario (`Username for 'https://host'`) y luego
//! la contraseña (`Password for 'https://usuario@host'`). El texto se
//! traduce según el idioma de git, así que se reconoce por la URL entre
//! comillas: sin usuario es la pregunta del usuario; con usuario, la de la
//! contraseña.

use crate::{Account, ProviderKind, hostname};

/// Pregunta de credenciales de git por HTTPS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitPrompt {
    Username { host: String },
    Password { host: String, user: String },
}

impl GitPrompt {
    /// Reconoce una pregunta de git; `None` si es otra cosa (passphrase de
    /// ssh, host desconocido…).
    pub fn parse(prompt: &str) -> Option<Self> {
        let start = prompt.find('\'')? + 1;
        let end = start + prompt[start..].find('\'')?;
        let url = &prompt[start..end];
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))?;
        let authority = rest.split('/').next()?;
        match authority.rsplit_once('@') {
            Some((user, host)) => Some(GitPrompt::Password {
                host: host.to_owned(),
                user: user.to_owned(),
            }),
            None => Some(GitPrompt::Username {
                host: authority.to_owned(),
            }),
        }
    }

    pub fn host(&self) -> &str {
        match self {
            GitPrompt::Username { host } | GitPrompt::Password { host, .. } => host,
        }
    }
}

impl Account {
    /// Usuario con el que el proveedor acepta el token por HTTPS.
    pub fn git_username(&self) -> &str {
        match self.kind {
            ProviderKind::GitLab => "oauth2",
            // Azure DevOps acepta cualquier usuario no vacío con un PAT.
            ProviderKind::AzureDevOps => "pat",
            ProviderKind::GitHub
            | ProviderKind::Bitbucket
            | ProviderKind::BitbucketServer
            | ProviderKind::Gitea => &self.username,
        }
    }

    /// Respuesta a `prompt` con el token de la cuenta, si la pregunta es de
    /// su servidor (y, en la contraseña, de su usuario).
    pub fn answer_git_prompt(&self, prompt: &GitPrompt, token: &str) -> Option<String> {
        if !self.serves_host(hostname(prompt.host())) {
            return None;
        }
        match prompt {
            GitPrompt::Username { .. } => Some(self.git_username().to_owned()),
            GitPrompt::Password { user, .. }
                if user == self.git_username() || user.eq_ignore_ascii_case(&self.username) =>
            {
                Some(token.to_owned())
            }
            GitPrompt::Password { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(kind: ProviderKind, host: &str) -> Account {
        Account {
            kind,
            host: host.into(),
            username: "ana".into(),
            api_base: None,
        }
    }

    #[test]
    fn prompts_are_recognised_by_their_url() {
        assert_eq!(
            GitPrompt::parse("Username for 'https://github.com': "),
            Some(GitPrompt::Username {
                host: "github.com".into()
            })
        );
        // El texto de git puede venir traducido.
        assert_eq!(
            GitPrompt::parse("Contraseña para 'https://ana@git.casa.test:3300': "),
            Some(GitPrompt::Password {
                host: "git.casa.test:3300".into(),
                user: "ana".into()
            })
        );
        assert_eq!(
            GitPrompt::parse("Enter passphrase for key '/home/a/.ssh/id_ed25519': "),
            None
        );
    }

    #[test]
    fn the_token_answers_its_own_server_only() {
        let gitea = account(ProviderKind::Gitea, "git.casa.test:3000");
        let user = GitPrompt::parse("Username for 'http://git.casa.test:3300': ").unwrap();
        assert_eq!(gitea.answer_git_prompt(&user, "t0k"), Some("ana".into()));
        let password = GitPrompt::parse("Password for 'http://ana@git.casa.test:3300': ").unwrap();
        assert_eq!(
            gitea.answer_git_prompt(&password, "t0k"),
            Some("t0k".into())
        );
        let other_user = GitPrompt::parse("Password for 'http://luis@git.casa.test': ").unwrap();
        assert_eq!(gitea.answer_git_prompt(&other_user, "t0k"), None);
        let other_host = GitPrompt::parse("Username for 'https://github.com': ").unwrap();
        assert_eq!(gitea.answer_git_prompt(&other_host, "t0k"), None);

        let gitlab = account(ProviderKind::GitLab, "gitlab.com");
        let user = GitPrompt::parse("Username for 'https://gitlab.com': ").unwrap();
        assert_eq!(
            gitlab.answer_git_prompt(&user, "t0k"),
            Some("oauth2".into())
        );
        let password = GitPrompt::parse("Password for 'https://oauth2@gitlab.com': ").unwrap();
        assert_eq!(
            gitlab.answer_git_prompt(&password, "t0k"),
            Some("t0k".into())
        );
    }
}
