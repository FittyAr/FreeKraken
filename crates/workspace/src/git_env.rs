//! Entorno de git que depende de las preferencias: proxy (AUTH-06), Git
//! Credential Manager (AUTH-07) y variables del shell de inicio de sesión
//! para los hooks (HOOK-01). Se aplica a los servicios (clonar, acciones en
//! lote…) y a cada repo abierto, y se recalcula al cambiar las preferencias.

use freekraken_git_cli::environment;
use freekraken_settings::{GitSettings, ProxyMode};
use gpui::{AppContext as _, Context};

use crate::Workspace;

/// Lo que la app añade al entorno de git, para poder quitarlo después.
#[derive(Debug, Default)]
pub(crate) struct GitEnvState {
    /// Variables puestas en la última aplicación.
    applied: Vec<(String, String)>,
    /// Entorno del shell de login (se resuelve una vez, en segundo plano).
    shell: Option<Vec<(String, String)>>,
    /// Proxy del sistema detectado al arrancar.
    system_proxy: Option<String>,
}

/// Configuración de git según las preferencias.
fn config_entries(
    settings: &GitSettings,
    system_proxy: Option<&str>,
    manager: Option<Vec<(String, String)>>,
) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let proxy = match settings.proxy {
        ProxyMode::Git => None,
        ProxyMode::None => Some(String::new()),
        ProxyMode::System => system_proxy.map(str::to_owned),
        ProxyMode::Manual => settings
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(str::to_owned),
    };
    if let Some(proxy) = proxy {
        entries.push(("http.proxy".to_owned(), proxy));
    }
    if settings.credential_manager
        && let Some(manager) = manager
    {
        entries.extend(manager);
    }
    entries
}

/// Variables de entorno completas: las del shell (si están activadas) y la
/// configuración.
fn env_for(state: &GitEnvState, settings: &GitSettings) -> Vec<(String, String)> {
    let manager = settings
        .credential_manager
        .then(environment::credential_manager_config)
        .flatten();
    let mut env = Vec::new();
    if settings.login_shell_env
        && let Some(shell) = &state.shell
    {
        // Lo que la app ya fija para git (askpass, perfil…) no se pisa.
        env.extend(
            shell
                .iter()
                .filter(|(k, _)| !k.starts_with("GIT_") && !k.ends_with("ASKPASS"))
                .cloned(),
        );
    }
    let config = config_entries(settings, state.system_proxy.as_deref(), manager);
    env.extend(environment::config_env(&config));
    env
}

impl Workspace {
    /// Detecta el proxy del sistema y el entorno del shell de login en
    /// segundo plano y, al terminar, aplica el entorno de git.
    pub(crate) fn init_git_env(&mut self, cx: &mut Context<Self>) {
        // En los tests (sin vigilancia de archivos) no se lanzan programas.
        if !self.services.watch_files {
            return;
        }
        let want_shell = self.settings.git.login_shell_env;
        let task = cx.background_spawn(async move {
            let proxy = environment::system_proxy();
            let shell = want_shell
                .then(|| environment::login_shell_env(std::time::Duration::from_secs(5)))
                .flatten();
            (proxy, shell)
        });
        cx.spawn(async move |this, cx| {
            let (proxy, shell) = task.await;
            let _ = this.update(cx, |this, cx| {
                if shell.is_none() && want_shell && !cfg!(windows) {
                    tracing::warn!("no se pudo leer el entorno del shell de login");
                }
                this.git_env.system_proxy = proxy;
                this.git_env.shell = shell;
                this.apply_git_env(cx);
            });
        })
        .detach();
    }

    /// Aplica el entorno de git de las preferencias actuales.
    pub(crate) fn apply_git_env(&mut self, cx: &mut Context<Self>) {
        let env = env_for(&self.git_env, &self.settings.git);
        let previous = std::mem::replace(&mut self.git_env.applied, env.clone());
        if previous == env {
            return;
        }
        let stale: Vec<String> = previous
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| !env.iter().any(|(n, _)| n == k))
            .collect();
        self.services
            .git_env
            .retain(|(k, _)| !previous.iter().any(|(p, _)| p == k));
        // Delante: lo que fija la app después (askpass, perfil) gana.
        let mut base = env.clone();
        base.append(&mut self.services.git_env);
        self.services.git_env = base;
        for tab in &self.tabs {
            let (env, stale) = (env.clone(), stale.clone());
            tab.repo.update(cx, |repo, _| {
                repo.configure_git(move |git| {
                    let git = stale
                        .iter()
                        .fold(git, freekraken_git_cli::GitCli::without_env);
                    env.into_iter().fold(git, |git, (k, v)| git.with_env(k, v))
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn proxy_follows_the_preferences() {
        let mut settings = GitSettings::default();
        let entries = |s: &GitSettings| config_entries(s, Some("http://sys:1"), None);
        assert_eq!(
            entries(&settings),
            [("http.proxy".to_owned(), "http://sys:1".to_owned())]
        );
        settings.proxy = ProxyMode::None;
        assert_eq!(
            entries(&settings),
            [("http.proxy".to_owned(), String::new())]
        );
        settings.proxy = ProxyMode::Git;
        assert!(entries(&settings).is_empty());
        settings.proxy = ProxyMode::Manual;
        settings.proxy_url = Some(" http://mio:3128 ".into());
        assert_eq!(
            entries(&settings),
            [("http.proxy".to_owned(), "http://mio:3128".to_owned())]
        );
        settings.credential_manager = true;
        let manager = vec![("credential.helper".to_owned(), "gcm".to_owned())];
        assert_eq!(config_entries(&settings, None, Some(manager)).len(), 2);
    }
}
