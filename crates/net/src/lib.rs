//! Conexiones HTTP de la app. Todas (proveedores, IA, avatares,
//! actualizaciones y plugins) usan el proxy de las preferencias, el mismo
//! que git, y lo cambian en caliente.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

pub use ureq;
use ureq::Agent;
use ureq::config::{Config, ConfigBuilder};
use ureq::typestate::AgentScope;

/// Da el proxy de una dirección: vacío es conexión directa y `None`, el de
/// las variables de entorno. Puede bloquear (evaluar un PAC).
pub type Resolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Qué proxy usan las conexiones nuevas.
#[derive(Clone, Default)]
pub enum ProxyRule {
    /// El de las variables de entorno, si hay.
    #[default]
    Environment,
    /// Siempre ese; vacío, conexión directa.
    Fixed(String),
    /// Depende del servidor.
    PerServer(Resolver),
}

struct State {
    rule: ProxyRule,
    /// Lo que dio [`ProxyRule::PerServer`] para cada servidor.
    resolved: HashMap<String, Option<String>>,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);

/// Cambia el proxy de las conexiones que se abran desde ahora.
pub fn set_proxy(rule: ProxyRule) {
    *STATE.write().unwrap_or_else(PoisonError::into_inner) = Some(State {
        rule,
        resolved: HashMap::new(),
    });
}

/// `https://host:puerto` de una dirección.
fn origin(url: &str) -> &str {
    let start = url.find("://").map_or(0, |ix| ix + 3);
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |ix| start + ix);
    &url[..end]
}

fn host(url: &str) -> &str {
    let origin = origin(url);
    let rest = origin.split_once("://").map_or(origin, |(_, r)| r);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    if let Some(end) = rest.strip_prefix('[').and_then(|r| r.find(']')) {
        return &rest[1..=end];
    }
    rest.split(':').next().unwrap_or(rest)
}

/// Servidores a los que se va sin proxy: este equipo y los de `NO_PROXY`.
fn is_bypassed(host: &str, no_proxy: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    local
        || no_proxy
            .split(',')
            .map(|entry| entry.trim().trim_start_matches('*').trim_start_matches('.'))
            .filter(|entry| !entry.is_empty())
            .any(|entry| {
                let entry = entry.to_ascii_lowercase();
                host == entry || host.ends_with(&format!(".{entry}"))
            })
}

/// Proxy para `url`: `None` deja el de las variables de entorno.
fn proxy_for(url: &str) -> Option<String> {
    let origin = origin(url).to_owned();
    let resolver = {
        let state = STATE.read().unwrap_or_else(PoisonError::into_inner);
        let state = state.as_ref()?;
        match &state.rule {
            ProxyRule::Environment => return None,
            ProxyRule::Fixed(proxy) => return Some(proxy.trim().to_owned()),
            ProxyRule::PerServer(resolver) => match state.resolved.get(&origin) {
                Some(known) => return known.clone(),
                None => resolver.clone(),
            },
        }
    };
    // Sin el cerrojo: puede tardar.
    let found = resolver(&origin);
    if let Some(state) = STATE
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        && matches!(state.rule, ProxyRule::PerServer(_))
    {
        state.resolved.insert(origin, found.clone());
    }
    found
}

/// Proxy para `url` sin contar los servidores que van directos.
fn effective_proxy(url: &str) -> Option<String> {
    let proxy = proxy_for(url)?;
    let no_proxy = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    Some(if is_bypassed(host(url), &no_proxy) {
        String::new()
    } else {
        proxy
    })
}

fn with_proxy(config: ConfigBuilder<AgentScope>, proxy: Option<&str>) -> ConfigBuilder<AgentScope> {
    match proxy {
        None => config,
        Some("") => config.proxy(None),
        Some(proxy) => match ureq::Proxy::new(proxy) {
            Ok(proxy) => config.proxy(Some(proxy)),
            Err(err) => {
                tracing::warn!(error = %err, "el proxy configurado no es válido");
                config
            }
        },
    }
}

/// Configuración para una conexión suelta a `url`.
pub fn config(url: &str) -> ConfigBuilder<AgentScope> {
    with_proxy(Agent::config_builder(), effective_proxy(url).as_deref())
}

/// Cliente que conserva sus conexiones abiertas y se adapta si cambia el
/// proxy.
#[derive(Clone)]
pub struct Client {
    build: fn(ConfigBuilder<AgentScope>) -> Config,
    agents: Arc<Mutex<HashMap<Option<String>, Agent>>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    /// `build` termina la configuración (tiempos límite, identificación…).
    pub fn new(build: fn(ConfigBuilder<AgentScope>) -> Config) -> Self {
        Self {
            build,
            agents: Arc::default(),
        }
    }

    /// Agente para pedir `url`. Puede bloquear la primera vez que se va a un
    /// servidor si el proxy depende de él.
    pub fn agent(&self, url: &str) -> Agent {
        let proxy = effective_proxy(url);
        self.agents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(proxy)
            .or_insert_with_key(|proxy| {
                let config = with_proxy(Agent::config_builder(), proxy.as_deref());
                Agent::new_with_config((self.build)(config))
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn origins_and_hosts() {
        assert_eq!(origin("https://a.b:8/c?d"), "https://a.b:8");
        assert_eq!(host("https://ana@a.b:8/c"), "a.b");
        assert_eq!(host("http://[::1]:3000/x"), "::1");
        assert_eq!(host("http://a.b"), "a.b");
    }

    #[test]
    fn local_and_excluded_servers_go_direct() {
        for host in [
            "localhost",
            "127.0.0.1",
            "::1",
            "git.casa.test",
            "casa.test",
        ] {
            assert!(is_bypassed(host, "otro.test, .casa.test"), "{host}");
        }
        assert!(!is_bypassed("micasa.test", "*.casa.test"));
        assert!(!is_bypassed("example.com", ""));
    }

    // Una sola prueba toca el estado común.
    #[test]
    fn the_rule_changes_live_and_resolves_each_server_once() {
        assert_eq!(effective_proxy("https://example.com/x"), None);
        set_proxy(ProxyRule::Fixed("http://proxy:3128".into()));
        assert_eq!(
            effective_proxy("https://example.com/x").as_deref(),
            Some("http://proxy:3128")
        );
        assert_eq!(
            effective_proxy("http://localhost:11434").as_deref(),
            Some("")
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        set_proxy(ProxyRule::PerServer(Arc::new(move |origin| {
            seen.lock().unwrap().push(origin.to_owned());
            Some("http://pac:1".to_owned())
        })));
        for _ in 0..2 {
            assert_eq!(
                effective_proxy("https://example.com/y").as_deref(),
                Some("http://pac:1")
            );
        }
        assert_eq!(*calls.lock().unwrap(), ["https://example.com"]);
        set_proxy(ProxyRule::Environment);
        assert_eq!(effective_proxy("https://example.com/x"), None);
    }
}
