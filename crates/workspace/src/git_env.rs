//! Entorno de git que depende de las preferencias: proxy (AUTH-06), Git
//! Credential Manager (AUTH-07), el credential helper propio (AUTH-01) y
//! variables del shell de inicio de sesión para los hooks (HOOK-01). Se
//! aplica a los servicios (clonar, acciones en lote…) y a cada repo abierto,
//! y se recalcula al cambiar las preferencias.

use freekraken_git_cli::environment;
use freekraken_i18n::{t, t_with};
use freekraken_net::ProxyRule;
use freekraken_settings::{GitSettings, ProxyMode};
use gpui::{AppContext as _, Context, Window};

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
    /// El sistema elige el proxy con un PAC o por WPAD (AUTH-06).
    pac: bool,
    /// Proxy de cada servidor de los remotos según el PAC.
    pac_proxies: std::collections::BTreeMap<String, String>,
    /// Servidores ya resueltos o en curso.
    pac_asked: std::collections::HashSet<String>,
    /// El sistema usa un PAC pero no hay motor JavaScript para evaluarlo
    /// (en Linux, falta `JavaScriptCoreGTK`): git va sin proxy.
    pub(crate) pac_engine_missing: bool,
    /// El aviso de que falta el motor del PAC ya se mostró.
    pac_warning_shown: bool,
}

/// `git` con el proxy del PAC para el servidor de `url` (`origin`, si hay
/// que resolverlo; ver [`Workspace::pac_origin_for`]). Bloquea: llamarla
/// en segundo plano. Devuelve también lo resuelto, para recordarlo.
pub(crate) fn with_pac_proxy(
    git: freekraken_git_cli::GitCli,
    origin: Option<String>,
) -> (freekraken_git_cli::GitCli, Option<(String, String)>) {
    let Some(origin) = origin else {
        return (git, None);
    };
    match environment::pac_proxies(
        std::slice::from_ref(&origin),
        std::time::Duration::from_secs(10),
    )
    .into_iter()
    .next()
    {
        Some((origin, proxy)) => (
            git.with_config(format!("http.{origin}.proxy"), proxy.clone()),
            Some((origin, proxy)),
        ),
        None => (git, None),
    }
}

/// Configuración de git según las preferencias.
fn config_entries(
    settings: &GitSettings,
    system_proxy: Option<&str>,
    pac: &std::collections::BTreeMap<String, String>,
    manager: Option<Vec<(String, String)>>,
    helper: Option<String>,
) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    // Proxy automático: uno por servidor (vacío, conexión directa).
    if settings.proxy == ProxyMode::System && system_proxy.is_none() {
        entries.extend(
            pac.iter()
                .map(|(origin, proxy)| (format!("http.{origin}.proxy"), proxy.clone())),
        );
    }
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
    // El propio, el último: git pregunta antes a los del usuario.
    if let Some(helper) = helper {
        entries.push(("credential.helper".to_owned(), helper));
    }
    entries
}

/// `credential.helper` del ejecutable de la app, si hace de askpass (su
/// ruta es la de `GIT_ASKPASS`).
fn own_helper(app_env: &[(String, String)]) -> Option<String> {
    app_env
        .iter()
        .find(|(k, v)| k == "GIT_ASKPASS" && !v.is_empty())
        .map(|(_, program)| {
            freekraken_askpass::helper::helper_config(std::path::Path::new(program))
        })
}

/// Variables de entorno completas: las del shell (si están activadas) y la
/// configuración.
fn env_for(
    state: &GitEnvState,
    settings: &GitSettings,
    helper: Option<String>,
) -> Vec<(String, String)> {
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
    let config = config_entries(
        settings,
        state.system_proxy.as_deref(),
        &state.pac_proxies,
        manager,
        helper,
    );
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
            let pac = proxy.is_none() && environment::system_uses_pac();
            let engine_missing = pac && !environment::pac_engine_available();
            let shell = want_shell
                .then(|| environment::login_shell_env(std::time::Duration::from_secs(5)))
                .flatten();
            (proxy, pac, engine_missing, shell)
        });
        cx.spawn(async move |this, cx| {
            let (proxy, pac, engine_missing, shell) = task.await;
            let _ = this.update(cx, |this, cx| {
                if shell.is_none() && want_shell && !cfg!(windows) {
                    tracing::warn!("no se pudo leer el entorno del shell de login");
                }
                this.git_env.system_proxy = proxy;
                this.git_env.pac = pac;
                this.git_env.pac_engine_missing = engine_missing;
                if engine_missing {
                    tracing::warn!(
                        "el sistema usa un PAC, pero no hay motor JavaScript para evaluarlo"
                    );
                }
                this.git_env.shell = shell;
                this.apply_git_env(cx);
            });
        })
        .detach();
    }

    /// Relee el entorno del shell de inicio de sesión sin reiniciar.
    #[allow(clippy::unused_self, reason = "acción de un botón de la vista")]
    pub(crate) fn reload_shell_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            environment::login_shell_env(std::time::Duration::from_secs(5))
        });
        cx.spawn_in(window, async move |this, cx| {
            let shell = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(vars) = shell else {
                    crate::view::notify_error(window, t("prefs.git.shell_env_failed"), cx);
                    return;
                };
                let n = vars.len().to_string();
                this.git_env.shell = Some(vars);
                this.apply_git_env(cx);
                crate::view::notify_info(
                    window,
                    t_with("prefs.git.shell_env_reloaded", &[("n", &n)]),
                    cx,
                );
            });
        })
        .detach();
    }

    /// Con un proxy automático (PAC o WPAD), resuelve en segundo plano el
    /// de cada servidor HTTP(S) de los remotos abiertos que aún no se
    /// conozca y lo pasa a git (AUTH-06).
    pub(crate) fn refresh_pac(&mut self, cx: &mut Context<Self>) {
        if !self.git_env.pac
            || self.git_env.pac_engine_missing
            || self.settings.git.proxy != ProxyMode::System
        {
            return;
        }
        let mut origins: Vec<String> = self
            .tabs
            .iter()
            .filter_map(|tab| tab.repo.read(cx).snapshot().cloned())
            .flat_map(|snapshot| {
                snapshot
                    .refs
                    .remotes
                    .iter()
                    .filter_map(|r| r.url.as_deref().and_then(environment::http_origin))
                    .collect::<Vec<_>>()
            })
            .filter(|origin| !self.git_env.pac_asked.contains(origin))
            .collect();
        origins.sort();
        origins.dedup();
        if origins.is_empty() {
            return;
        }
        self.git_env.pac_asked.extend(origins.iter().cloned());
        let task = cx.background_spawn(async move {
            environment::pac_proxies(&origins, std::time::Duration::from_secs(10))
        });
        cx.spawn(async move |this, cx| {
            let resolved = task.await;
            if resolved.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.git_env.pac_proxies.extend(resolved);
                this.apply_git_env(cx);
            });
        })
        .detach();
    }

    /// Avisa una vez si el sistema usa un PAC y no hay con qué evaluarlo,
    /// en vez de ir sin proxy en silencio.
    pub(crate) fn warn_pac_engine_missing(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if !self.git_env.pac_engine_missing
            || self.git_env.pac_warning_shown
            || self.settings.git.proxy != ProxyMode::System
        {
            return;
        }
        self.git_env.pac_warning_shown = true;
        let key = if cfg!(target_os = "linux") {
            "prefs.network.pac_engine_missing_linux"
        } else {
            "prefs.network.pac_engine_missing"
        };
        let message = freekraken_i18n::t(key);
        tracing::warn!(target: freekraken_telemetry::ACTIVITY_TARGET, "{message}");
        window.defer(cx, move |window, cx| {
            crate::view::notify_warning(window, message, cx);
        });
    }

    /// Servidor de `url` cuyo proxy hay que resolver con el PAC antes de
    /// usarlo (un clonado nuevo), si el PAC está activo y no se conoce aún.
    pub(crate) fn pac_origin_for(&self, url: &str) -> Option<String> {
        if !self.git_env.pac
            || self.git_env.pac_engine_missing
            || self.settings.git.proxy != ProxyMode::System
        {
            return None;
        }
        let origin = environment::http_origin(url)?;
        (!self.git_env.pac_proxies.contains_key(&origin)).then_some(origin)
    }

    /// Recuerda el proxy resuelto con el PAC para un servidor (al clonar) y
    /// lo aplica a git.
    pub(crate) fn remember_pac_proxy(
        &mut self,
        resolved: (String, String),
        cx: &mut Context<Self>,
    ) {
        self.git_env.pac_asked.insert(resolved.0.clone());
        self.git_env.pac_proxies.insert(resolved.0, resolved.1);
        self.apply_git_env(cx);
    }

    /// Proxy de las conexiones que hace la app y no git, según las
    /// preferencias de red.
    fn proxy_rule(&self) -> ProxyRule {
        match self.settings.git.proxy {
            ProxyMode::Git => ProxyRule::Environment,
            ProxyMode::None => ProxyRule::Fixed(String::new()),
            ProxyMode::Manual => self
                .settings
                .git
                .proxy_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map_or(ProxyRule::Environment, |u| ProxyRule::Fixed(u.to_owned())),
            ProxyMode::System => match &self.git_env.system_proxy {
                Some(proxy) => ProxyRule::Fixed(proxy.clone()),
                None if self.git_env.pac && !self.git_env.pac_engine_missing => {
                    ProxyRule::PerServer(std::sync::Arc::new(|origin| {
                        let origins = [environment::http_origin(origin)?];
                        environment::pac_proxies(&origins, std::time::Duration::from_secs(10))
                            .into_iter()
                            .next()
                            .map(|(_, proxy)| proxy)
                    }))
                }
                None => ProxyRule::Environment,
            },
        }
    }

    /// Aplica el entorno de git de las preferencias actuales.
    pub(crate) fn apply_git_env(&mut self, cx: &mut Context<Self>) {
        // En los tests, el proceso entero comparte la regla.
        if self.services.watch_files {
            freekraken_net::set_proxy(self.proxy_rule());
        }
        let helper = own_helper(&self.services.git_env);
        let env = env_for(&self.git_env, &self.settings.git, helper);
        self.refresh_pac(cx);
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
        let none = std::collections::BTreeMap::new();
        let entries = |s: &GitSettings| config_entries(s, Some("http://sys:1"), &none, None, None);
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
        assert_eq!(
            config_entries(&settings, None, &none, Some(manager), None).len(),
            2
        );
    }

    #[test]
    fn pac_proxies_are_scoped_by_server() {
        let pac = std::collections::BTreeMap::from([
            (
                "https://git.casa.test".to_owned(),
                "http://proxy:3128".to_owned(),
            ),
            ("https://github.com".to_owned(), String::new()),
        ]);
        let settings = GitSettings::default();
        assert_eq!(settings.proxy, ProxyMode::System);
        assert_eq!(
            config_entries(&settings, None, &pac, None, None),
            [
                (
                    "http.https://git.casa.test.proxy".to_owned(),
                    "http://proxy:3128".to_owned()
                ),
                ("http.https://github.com.proxy".to_owned(), String::new()),
            ]
        );
        // Un proxy fijo del sistema o elegido a mano manda.
        assert_eq!(
            config_entries(&settings, Some("http://sys:1"), &pac, None, None),
            [("http.proxy".to_owned(), "http://sys:1".to_owned())]
        );
    }

    #[test]
    fn own_helper_goes_last() {
        let app_env = vec![("GIT_ASKPASS".to_owned(), "/opt/fk/freekraken".to_owned())];
        let helper = own_helper(&app_env);
        assert_eq!(
            helper.as_deref(),
            Some("!'/opt/fk/freekraken' --git-credential")
        );
        let settings = GitSettings {
            proxy: ProxyMode::Git,
            credential_manager: true,
            ..GitSettings::default()
        };
        let manager = vec![
            ("credential.helper".to_owned(), String::new()),
            ("credential.helper".to_owned(), "gcm".to_owned()),
        ];
        let entries = config_entries(
            &settings,
            None,
            &std::collections::BTreeMap::new(),
            Some(manager),
            helper,
        );
        assert_eq!(
            entries.last(),
            Some(&(
                "credential.helper".to_owned(),
                "!'/opt/fk/freekraken' --git-credential".to_owned()
            ))
        );
        assert_eq!(own_helper(&[]), None);
    }
}
