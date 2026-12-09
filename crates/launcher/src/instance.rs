//! Instancia única: la primera ejecución escucha en un socket local; las
//! siguientes le pasan sus peticiones y terminan.
//!
//! En Unix el socket es un archivo en el directorio de ejecución del
//! usuario (`XDG_RUNTIME_DIR` o el temporal propio), no un nombre abstracto,
//! para que otros usuarios del equipo no puedan conectarse.
//!
//! El socket es del perfil en uso: al cambiar de perfil sin reiniciar, la
//! ventana suelta el del anterior ([`Listening`] se descarta) y escucha en
//! el del nuevo ([`listen`]).

use std::fmt::Write as _;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name, Stream};
use sha2::{Digest as _, Sha256};

use crate::Request;

/// Resultado de pedir la instancia única.
#[derive(Debug)]
pub enum Instance {
    /// Esta es la primera: escucha en segundo plano mientras viva el
    /// [`Listening`].
    Primary(Listening),
    /// Ya había una y recibió las peticiones.
    Secondary,
}

/// Nombre del socket para un directorio de datos (cada modo portable o
/// perfil tiene su propia instancia).
pub fn socket_name(data_dir: &Path) -> String {
    let digest = Sha256::digest(data_dir.to_string_lossy().as_bytes());
    let hex = digest[..6].iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    });
    format!("freekraken-{hex}.sock")
}

#[cfg(unix)]
fn socket_path(name: &str) -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir)
        .join(name)
}

fn name_of(name: &str) -> io::Result<Name<'static>> {
    #[cfg(unix)]
    {
        use interprocess::local_socket::GenericFilePath;
        socket_path(name)
            .to_fs_name::<GenericFilePath>()
            .map(Name::into_owned)
    }
    #[cfg(not(unix))]
    {
        use interprocess::local_socket::GenericNamespaced;
        name.to_owned()
            .to_ns_name::<GenericNamespaced>()
            .map(Name::into_owned)
    }
}

/// Socket de la instancia única en uso. Al descartarlo deja de escuchar y
/// libera el nombre para otra ventana.
#[derive(Debug)]
pub struct Listening {
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Listening {
    /// Nombre del socket en el que escucha.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Despierta el hilo, que está esperando una conexión.
        if let Ok(stream) = name_of(&self.name).and_then(Stream::connect) {
            let _ = send(stream, &[]);
            // Al terminar el hilo se suelta el nombre: quien venga después
            // ya no lo encuentra ocupado.
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// Envía `requests` a la instancia que ya corre para `data_dir` o, si no
/// hay ninguna, se queda con el socket y llama a `on_request` con lo que
/// envíen las siguientes ejecuciones (desde un hilo propio).
pub fn acquire(
    data_dir: &Path,
    requests: &[Request],
    on_request: impl Fn(Vec<Request>) + Send + 'static,
) -> io::Result<Instance> {
    let name = socket_name(data_dir);
    if let Ok(stream) = Stream::connect(name_of(&name)?) {
        send(stream, requests)?;
        return Ok(Instance::Secondary);
    }
    start_listening(name, on_request).map(Instance::Primary)
}

/// Escucha en el socket de `data_dir` (al cambiar de perfil). Devuelve
/// `None` si otra ventana ya lo tiene: no se le quita.
pub fn listen(
    data_dir: &Path,
    on_request: impl Fn(Vec<Request>) + Send + 'static,
) -> io::Result<Option<Listening>> {
    let name = socket_name(data_dir);
    if let Ok(stream) = Stream::connect(name_of(&name)?) {
        // Sin peticiones, la otra ventana no hace nada.
        send(stream, &[])?;
        return Ok(None);
    }
    start_listening(name, on_request).map(Some)
}

fn start_listening(
    name: String,
    on_request: impl Fn(Vec<Request>) + Send + 'static,
) -> io::Result<Listening> {
    let listener = ListenerOptions::new()
        .name(name_of(&name)?)
        .try_overwrite(true)
        .create_sync()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::Builder::new()
        .name("instancia-unica".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let received = conn.and_then(receive);
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                match received {
                    Ok(requests) if requests.is_empty() => {}
                    Ok(requests) => on_request(requests),
                    Err(err) => tracing::warn!(%err, "petición de otra instancia ilegible"),
                }
            }
        })?;
    Ok(Listening {
        name,
        stop,
        thread: Some(thread),
    })
}

fn send(stream: Stream, requests: &[Request]) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = serde_json::to_string(requests).map_err(io::Error::other)?;
    line.push('\n');
    stream.get_mut().write_all(line.as_bytes())?;
    // Espera el acuse para no salir antes de que la otra lo lea.
    let mut ack = String::new();
    stream.read_line(&mut ack)?;
    Ok(())
}

fn receive(stream: Stream) -> io::Result<Vec<Request>> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    // Una petición son unas pocas rutas: se limita para no leer sin fin.
    (&mut stream).take(64 * 1024).read_line(&mut line)?;
    let requests = serde_json::from_str(&line).map_err(io::Error::other)?;
    stream.get_mut().write_all(b"ok\n")?;
    Ok(requests)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn names_depend_on_the_data_dir() {
        let a = socket_name(Path::new("/a"));
        assert_eq!(a, socket_name(Path::new("/a")));
        assert_ne!(a, socket_name(Path::new("/b")));
        assert!(a.starts_with("freekraken-"));
        assert!(Path::new(&a).extension().is_some_and(|e| e == "sock"));
    }

    #[test]
    fn a_second_instance_hands_over_its_requests() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let first = acquire(dir.path(), &[], move |r| {
            let _ = tx.send(r);
        })
        .unwrap();
        assert!(matches!(first, Instance::Primary(_)));

        let wanted = vec![Request::Open("/repo".into()), Request::Focus];
        let second = acquire(dir.path(), &wanted, |_| {}).unwrap();
        assert!(matches!(second, Instance::Secondary));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), wanted);
        drop(first);
    }

    /// Al cambiar de perfil, el socket del anterior queda libre y el del
    /// nuevo pasa a esta ventana.
    #[test]
    fn the_socket_follows_the_active_profile() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("a"), dir.path().join("b"));
        let (tx, rx) = mpsc::channel();
        let tx2 = tx.clone();
        let Instance::Primary(listening) = acquire(&old, &[], move |r| {
            let _ = tx.send(("a", r));
        })
        .unwrap() else {
            panic!("debía ser la primera");
        };
        // Otra ventana ya tiene el del perfil nuevo: no se le quita.
        let other = listen(&new, |_| {}).unwrap().expect("libre");
        assert!(listen(&new, |_| {}).unwrap().is_none());
        drop(other);

        drop(listening);
        let moved = listen(&new, move |r| {
            let _ = tx2.send(("b", r));
        })
        .unwrap()
        .expect("el nombre quedó libre");
        let wanted = vec![Request::Focus];
        // El perfil anterior ya no tiene ventana: quien lo pida es la primera.
        let again = acquire(&old, &wanted, |_| {}).unwrap();
        assert!(matches!(again, Instance::Primary(_)));
        assert!(matches!(
            acquire(&new, &wanted, |_| {}).unwrap(),
            Instance::Secondary
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ("b", wanted)
        );
        drop((moved, again));
    }
}
