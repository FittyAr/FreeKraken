//! Avatares de los autores para el grafo y los paneles.
//!
//! Una sola entidad por aplicación. Las imágenes salen de la caché en disco
//! y, solo si el usuario lo permitió, de la red; mientras tanto se pintan las
//! iniciales. Las descargas van de dos en dos para no ocupar el ejecutor.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use freekraken_avatars::{AvatarCache, AvatarFormat};
use gpui::{AppContext as _, Context, Image, ImageFormat};

const MAX_IN_FLIGHT: usize = 2;

enum Slot {
    Queued,
    Loading,
    Ready(Arc<Image>),
    Missing,
}

/// Avatares cargados, por correo normalizado.
pub struct AvatarStore {
    cache: AvatarCache,
    /// Mostrar avatares (si no, siempre iniciales).
    enabled: bool,
    /// Permitir descargas.
    network: bool,
    slots: HashMap<String, Slot>,
    queue: VecDeque<String>,
    in_flight: usize,
    /// Cabecera `Authorization` para los avatares de proveedor cuya URL
    /// empieza por el prefijo (servidores que los sirven solo con sesión).
    authorizations: Vec<(String, String)>,
}

impl AvatarStore {
    pub fn new(dir: PathBuf, enabled: bool, network: bool) -> Self {
        Self {
            cache: AvatarCache::new(dir),
            enabled,
            network,
            slots: HashMap::new(),
            queue: VecDeque::new(),
            in_flight: 0,
            authorizations: Vec::new(),
        }
    }

    /// Cambia con qué cabecera se piden los avatares de proveedor de cada
    /// prefijo de URL. Fuera de esos prefijos (Gravatar, otros proveedores)
    /// no se manda ninguna.
    pub fn set_authorizations(&mut self, authorizations: Vec<(String, String)>) {
        if authorizations != self.authorizations {
            // Los que faltaron sin sesión se reintentan con ella.
            self.slots.retain(|_, slot| !matches!(slot, Slot::Missing));
            self.authorizations = authorizations;
        }
    }

    fn authorization(&self, url: &str) -> Option<String> {
        self.authorizations
            .iter()
            .find(|(prefix, _)| url.starts_with(prefix.as_str()))
            .map(|(_, header)| header.clone())
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn network(&self) -> bool {
        self.network
    }

    /// Cambia las preferencias. Al activar la red se reintentan los correos
    /// que no tenían avatar en caché.
    pub fn configure(&mut self, enabled: bool, network: bool, cx: &mut Context<Self>) {
        if (enabled, network) == (self.enabled, self.network) {
            return;
        }
        if network && !self.network {
            self.slots.retain(|_, slot| !matches!(slot, Slot::Missing));
        }
        self.enabled = enabled;
        self.network = network;
        cx.notify();
    }

    /// Imagen ya cargada de `email`.
    pub fn image(&self, email: &str) -> Option<Arc<Image>> {
        if !self.enabled {
            return None;
        }
        match self.slots.get(&key(email))? {
            Slot::Ready(image) => Some(image.clone()),
            _ => None,
        }
    }

    /// Imagen ya cargada del avatar de proveedor en `url`.
    pub fn image_url(&self, url: &str) -> Option<Arc<Image>> {
        if !self.enabled {
            return None;
        }
        match self.slots.get(&url_slot(url))? {
            Slot::Ready(image) => Some(image.clone()),
            _ => None,
        }
    }

    /// Pide el avatar de proveedor en `url` si todavía no se pidió.
    pub fn request_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if !self.enabled || url.is_empty() {
            return;
        }
        let key = url_slot(url);
        if self.slots.contains_key(&key) {
            return;
        }
        self.slots.insert(key.clone(), Slot::Queued);
        self.queue.push_back(key);
        self.pump(cx);
    }

    /// Pide el avatar de `email` si todavía no se pidió.
    pub fn request(&mut self, email: &str, cx: &mut Context<Self>) {
        if !self.enabled || email.is_empty() {
            return;
        }
        let key = key(email);
        if self.slots.contains_key(&key) {
            return;
        }
        self.slots.insert(key.clone(), Slot::Queued);
        self.queue.push_back(key);
        self.pump(cx);
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        while self.in_flight < MAX_IN_FLIGHT {
            let Some(email) = self.queue.pop_front() else {
                return;
            };
            self.in_flight += 1;
            self.slots.insert(email.clone(), Slot::Loading);
            let cache = self.cache.clone();
            let network = self.network;
            let lookup = email.clone();
            let authorization = lookup
                .strip_prefix(URL_PREFIX)
                .and_then(|url| self.authorization(url));
            let task = cx.background_spawn(async move {
                match lookup.strip_prefix(URL_PREFIX) {
                    Some(url) => cache.get_url_authorized(url, authorization.as_deref(), network),
                    None => cache.get(&lookup, network),
                }
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.in_flight -= 1;
                    let slot = match result {
                        Ok(Some(avatar)) => Slot::Ready(Arc::new(Image::from_bytes(
                            image_format(avatar.format),
                            avatar.bytes,
                        ))),
                        Ok(None) => Slot::Missing,
                        Err(err) => {
                            tracing::debug!(%err, "no se pudo obtener un avatar");
                            Slot::Missing
                        }
                    };
                    let ready = matches!(slot, Slot::Ready(_));
                    this.slots.insert(email, slot);
                    if ready {
                        cx.notify();
                    }
                    this.pump(cx);
                });
            })
            .detach();
        }
    }
}

/// Prefijo de las claves de avatares de proveedor (un correo no empieza
/// así).
const URL_PREFIX: &str = "url:";

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

fn url_slot(url: &str) -> String {
    format!("{URL_PREFIX}{}", url.trim())
}

fn image_format(format: AvatarFormat) -> ImageFormat {
    match format {
        AvatarFormat::Png => ImageFormat::Png,
        AvatarFormat::Jpeg => ImageFormat::Jpeg,
        AvatarFormat::Gif => ImageFormat::Gif,
        AvatarFormat::Webp => ImageFormat::Webp,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};

    use super::AvatarStore;

    #[test]
    fn provider_avatars_carry_the_session_only_on_their_server() {
        let mut store = AvatarStore::new(std::path::PathBuf::new(), true, true);
        store.set_authorizations(vec![("https://git.dc.test/bb/".into(), "Bearer x".into())]);
        assert_eq!(
            store
                .authorization("https://git.dc.test/bb/users/ana/avatar.png")
                .as_deref(),
            Some("Bearer x")
        );
        assert_eq!(
            store.authorization("https://secure.gravatar.com/avatar/x"),
            None
        );
        assert_eq!(
            store.authorization("https://git.dc.test/otro/users/ana/avatar.png"),
            None
        );
    }

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];

    #[gpui::test]
    fn cached_avatars_load_and_respect_the_preference(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let email = "Ana@Example.com";
        std::fs::write(dir.path().join(freekraken_avatars::email_hash(email)), PNG).unwrap();
        let store = cx.new(|_| AvatarStore::new(dir.path().to_path_buf(), true, false));

        store.update(cx, |s, cx| {
            s.request(email, cx);
            s.request("sin-avatar@example.com", cx);
        });
        cx.run_until_parked();
        store.read_with(cx, |s, _| {
            assert!(s.image(" ana@example.com").is_some());
            assert!(s.image("sin-avatar@example.com").is_none());
        });

        // Con los avatares desactivados se usan las iniciales.
        store.update(cx, |s, cx| s.configure(false, false, cx));
        store.read_with(cx, |s, _| assert!(s.image(email).is_none()));
    }

    #[gpui::test]
    fn provider_avatars_load_from_the_cache_by_url(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://avatars.example/ana";
        std::fs::write(dir.path().join(freekraken_avatars::url_key(url)), PNG).unwrap();
        let store = cx.new(|_| AvatarStore::new(dir.path().to_path_buf(), true, false));
        store.update(cx, |s, cx| {
            s.request_url(url, cx);
            s.request_url("https://avatars.example/otro", cx);
        });
        cx.run_until_parked();
        store.read_with(cx, |s, _| {
            assert!(s.image_url(url).is_some());
            assert!(s.image_url("https://avatars.example/otro").is_none());
            // Una URL no es un correo.
            assert!(s.image(url).is_none());
        });
    }
}
