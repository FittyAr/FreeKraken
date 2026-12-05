//! Servidor HTTP mínimo para los tests: respuestas fijas por método y ruta,
//! y registro de las peticiones recibidas.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Petición recibida.
#[derive(Debug, Clone)]
pub(crate) struct Received {
    pub method: String,
    /// Ruta con la consulta.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Received {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

type Route = (String, String, u16, String, Vec<(String, String)>);

pub(crate) struct MockServer {
    pub base: String,
    routes: Arc<Mutex<Vec<Route>>>,
    pub received: Arc<Mutex<Vec<Received>>>,
}

impl MockServer {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("puerto libre");
        let base = format!("http://{}", listener.local_addr().expect("dirección"));
        let routes: Arc<Mutex<Vec<Route>>> = Arc::default();
        let received: Arc<Mutex<Vec<Received>>> = Arc::default();
        let (r, log) = (routes.clone(), received.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().expect("clonar"));
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_owned();
                let target = parts.next().unwrap_or_default().to_owned();
                let mut headers = Vec::new();
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = header.trim().split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            length = v.trim().parse().unwrap_or(0);
                        }
                        headers.push((k.trim().to_owned(), v.trim().to_owned()));
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let path = target.split('?').next().unwrap_or_default().to_owned();
                log.lock().expect("log").push(Received {
                    method: method.clone(),
                    target,
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                });
                let found = r
                    .lock()
                    .expect("rutas")
                    .iter()
                    .find(|(m, p, ..)| *m == method && *p == path)
                    .cloned();
                let (status, body, extra) = found.map_or(
                    (404, r#"{"message":"Not Found"}"#.to_owned(), Vec::new()),
                    |r| (r.2, r.3, r.4),
                );
                let mut response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in extra {
                    let _ = write!(response, "{k}: {v}\r\n");
                }
                response.push_str("\r\n");
                response.push_str(&body);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            base,
            routes,
            received,
        }
    }

    pub(crate) fn route(&self, method: &str, path: &str, status: u16, body: &str) {
        self.route_with(method, path, status, body, &[]);
    }

    pub(crate) fn route_with(
        &self,
        method: &str,
        path: &str,
        status: u16,
        body: &str,
        headers: &[(&str, &str)],
    ) {
        self.routes.lock().expect("rutas").push((
            method.to_owned(),
            path.to_owned(),
            status,
            body.to_owned(),
            headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        ));
    }

    pub(crate) fn requests(&self) -> Vec<Received> {
        self.received.lock().expect("log").clone()
    }
}
