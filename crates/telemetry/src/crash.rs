//! Reportes de errores: qué sale de un panic y qué no.
//!
//! El cliente de Sentry rellena el evento con más datos de los que hacen falta
//! (nombre del equipo, modelo, rutas absolutas…). Antes de enviarlo se
//! reconstruye con una lista blanca: tipo y mensaje depurado del panic, pila
//! de llamadas con rutas relativas al código, versión, sistema operativo y
//! arquitectura. Todo lo demás se descarta.

/// Largo máximo del mensaje de un panic que se envía.
const MAX_MESSAGE: usize = 400;

/// Quita de un texto lo que podría ser del usuario: el contenido entre
/// comillas (rutas, ramas, mensajes en el `Debug` de un valor), las palabras
/// con `/`, `\` o `@` (rutas, URLs, correos) y los hashes largos. Las comillas
/// invertidas se respetan: la biblioteca estándar las usa para nombrar código
/// (`` `Option::unwrap()` ``).
pub fn scrub_text(text: &str) -> String {
    let mut unquoted = String::with_capacity(text.len());
    let mut closing: Option<char> = None;
    let mut previous = ' ';
    for c in text.chars() {
        match closing {
            Some(close) if c == close => {
                closing = None;
                unquoted.push(close);
            }
            Some(_) => {}
            // Un apóstrofo dentro de una palabra («don't») no abre nada.
            None if c == '\'' && previous.is_alphanumeric() => unquoted.push(c),
            None => {
                if let Some(close) = closing_quote(c) {
                    closing = Some(close);
                    unquoted.push(c);
                    unquoted.push('…');
                } else {
                    unquoted.push(c);
                }
            }
        }
        previous = c;
    }

    let mut out = String::with_capacity(unquoted.len());
    let mut word = String::new();
    for c in unquoted.chars().chain(std::iter::once(' ')) {
        if c.is_whitespace() {
            out.push_str(&scrub_word(&word));
            word.clear();
            out.push(c);
        } else {
            word.push(c);
        }
    }
    out.pop();
    if out.chars().count() > MAX_MESSAGE {
        out = out.chars().take(MAX_MESSAGE).collect();
        out.push('…');
    }
    out
}

fn closing_quote(c: char) -> Option<char> {
    match c {
        '"' => Some('"'),
        '\'' => Some('\''),
        '«' => Some('»'),
        '“' => Some('”'),
        '‘' => Some('’'),
        _ => None,
    }
}

fn scrub_word(word: &str) -> String {
    if word.contains(['/', '\\', '@']) {
        return "<dato>".to_owned();
    }
    let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if bare.len() >= 12 && bare.chars().all(|c| c.is_ascii_hexdigit()) {
        return word.replace(bare, "<hash>");
    }
    word.to_owned()
}

/// Ruta de un archivo de código, sin la parte que depende del equipo donde se
/// compiló: `crates/…` para el código propio, `<crate>-<versión>/…` para las
/// dependencias y el nombre del archivo en el resto.
pub fn relative_source_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    if let Some(ix) = path.rfind("/crates/") {
        return path[ix + 1..].to_owned();
    }
    for marker in ["/registry/src/", "/git/checkouts/"] {
        if let Some(ix) = path.find(marker) {
            // Se salta el directorio del índice (`index.crates.io-…/`).
            let rest = &path[ix + marker.len()..];
            if let Some(slash) = rest.find('/') {
                return rest[slash + 1..].to_owned();
            }
        }
    }
    if let Some(ix) = path.find("/library/") {
        // Biblioteca estándar: `/rustc/<hash>/library/std/…`.
        return path[ix + 1..].to_owned();
    }
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// Marcos que pertenecen al mecanismo de panic de Rust, no al código que
/// falló.
fn is_panic_machinery(function: &str) -> bool {
    function.starts_with("core::panicking::")
        || function.starts_with("std::panicking::begin_panic")
        || function.starts_with("std::sys::backtrace::__rust_end_short_backtrace")
        || function.contains("rust_begin_unwind")
}

#[cfg(feature = "crash-reporting")]
pub(crate) fn sanitize_event(
    event: sentry::protocol::Event<'static>,
) -> sentry::protocol::Event<'static> {
    use sentry::protocol::{Context, Event, Exception, Frame, Map, Stacktrace, Values};

    let frames = |stacktrace: Option<Stacktrace>| {
        stacktrace.map(|st| {
            // Lo que va después del código que falló es la maquinaria del
            // panic y del propio cliente: no aporta y taparía al culpable.
            let cut = st
                .frames
                .iter()
                .position(|f| f.function.as_deref().is_some_and(is_panic_machinery))
                .unwrap_or(st.frames.len());
            Stacktrace {
                frames: st
                    .frames
                    .into_iter()
                    .take(cut)
                    .map(|f| {
                        let in_app = f
                            .function
                            .as_deref()
                            .is_some_and(|name| name.starts_with("freekraken"));
                        Frame {
                            function: f.function,
                            module: f.module,
                            filename: f.abs_path.or(f.filename).map(|p| relative_source_path(&p)),
                            lineno: f.lineno,
                            colno: f.colno,
                            in_app: Some(in_app),
                            ..Frame::default()
                        }
                    })
                    .collect(),
                ..Stacktrace::default()
            }
        })
    };
    let exception = event
        .exception
        .values
        .into_iter()
        .map(|e| Exception {
            ty: e.ty,
            value: e.value.as_deref().map(scrub_text),
            module: e.module,
            stacktrace: frames(e.stacktrace),
            mechanism: e.mechanism,
            ..Exception::default()
        })
        .collect::<Vec<_>>();

    let mut contexts = Map::new();
    for (key, context) in event.contexts {
        let kept = match context {
            Context::Os(os) => Context::Os(Box::new(sentry::protocol::OsContext {
                name: os.name,
                version: os.version,
                ..Default::default()
            })),
            Context::Device(device) => Context::Device(Box::new(sentry::protocol::DeviceContext {
                family: device.family,
                arch: device.arch,
                ..Default::default()
            })),
            Context::Other(map) if key == "rust" => Context::Other(
                map.into_iter()
                    .filter(|(k, _)| k == "version" || k == "channel")
                    .collect(),
            ),
            _ => continue,
        };
        contexts.insert(key, kept);
    }

    Event {
        event_id: event.event_id,
        level: event.level,
        timestamp: event.timestamp,
        platform: event.platform,
        release: event.release,
        environment: event.environment,
        sdk: event.sdk,
        exception: Values { values: exception },
        stacktrace: frames(event.stacktrace),
        message: event.message.as_deref().map(scrub_text),
        contexts,
        ..Event::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_values_paths_and_hashes_are_removed() {
        assert_eq!(
            scrub_text(
                r#"called `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound, message: "No such file" }"#
            ),
            r#"called `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound, message: "…" }"#
        );
        assert_eq!(
            scrub_text(
                "no se pudo abrir /home/ana/secreto ni C:\\Users\\ana al leer ana@example.org"
            ),
            "no se pudo abrir <dato> ni <dato> al leer <dato>"
        );
        assert_eq!(
            scrub_text("rama «feature/login» en 3f2a9c1d4e5b6a7f8091"),
            "rama «…» en <hash>"
        );
        assert_eq!(
            scrub_text("index out of bounds: the len is 3 but the index is 5"),
            "index out of bounds: the len is 3 but the index is 5"
        );
        assert_eq!(scrub_text("sin cerrar \"/home/ana"), "sin cerrar \"…");
        assert_eq!(scrub_text("can't find 'main'"), "can't find '…'");
    }

    #[test]
    fn long_messages_are_cut() {
        let text = "a ".repeat(500);
        assert_eq!(scrub_text(&text).chars().count(), MAX_MESSAGE + 1);
    }

    #[test]
    fn source_paths_lose_the_machine_part() {
        assert_eq!(
            relative_source_path("/home/ana/código/FreeKraken/crates/workspace/src/view.rs"),
            "crates/workspace/src/view.rs"
        );
        assert_eq!(
            relative_source_path(
                "/home/runner/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-0.2.0/src/app.rs"
            ),
            "gpui-0.2.0/src/app.rs"
        );
        assert_eq!(
            relative_source_path("/rustc/0123abcd/library/core/src/panicking.rs"),
            "library/core/src/panicking.rs"
        );
        assert_eq!(
            relative_source_path("C:\\Users\\ana\\build\\main.rs"),
            "main.rs"
        );
    }

    #[cfg(feature = "crash-reporting")]
    #[test]
    fn events_keep_only_the_whitelist() {
        use sentry::protocol::{
            Breadcrumb, Context, DeviceContext, Event, Exception, Frame, Map, OsContext,
            Stacktrace, User, Values,
        };

        let mut contexts = Map::new();
        contexts.insert(
            "os".into(),
            Context::Os(Box::new(OsContext {
                name: Some("Linux".into()),
                version: Some("6.9".into()),
                kernel_version: Some("6.9.1-ana-laptop".into()),
                ..Default::default()
            })),
        );
        contexts.insert(
            "device".into(),
            Context::Device(Box::new(DeviceContext {
                name: Some("portátil de Ana".into()),
                model: Some("MacBookPro18,3".into()),
                arch: Some("x86_64".into()),
                ..Default::default()
            })),
        );
        let mut extra = Map::new();
        extra.insert("repo".into(), "/home/ana/secreto".into());
        let event = Event {
            server_name: Some("ana-laptop".into()),
            user: Some(User {
                username: Some("ana".into()),
                ..Default::default()
            }),
            breadcrumbs: Values {
                values: vec![Breadcrumb {
                    message: Some("abrió /home/ana/secreto".into()),
                    ..Default::default()
                }],
            },
            extra,
            contexts,
            release: Some("freekraken@1.0.0".into()),
            exception: Values {
                values: vec![Exception {
                    ty: "panic".into(),
                    value: Some("no existe \"/home/ana/secreto\"".into()),
                    stacktrace: Some(Stacktrace {
                        frames: vec![
                            Frame {
                                function: Some("std::rt::lang_start".into()),
                                ..Default::default()
                            },
                            Frame {
                                function: Some("freekraken_workspace::tabs::open".into()),
                                filename: Some("tabs.rs".into()),
                                abs_path: Some("/home/ana/src/crates/workspace/src/tabs.rs".into()),
                                lineno: Some(12),
                                pre_context: vec!["let secreto = 1;".into()],
                                ..Default::default()
                            },
                            Frame {
                                function: Some("core::panicking::panic_fmt".into()),
                                ..Default::default()
                            },
                            Frame {
                                function: Some("current_stacktrace".into()),
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
            },
            ..Default::default()
        };

        let clean = sanitize_event(event);
        let json = serde_json::to_string(&clean).unwrap();
        for leaked in ["ana", "secreto", "MacBook", "portátil"] {
            assert!(!json.contains(leaked), "se filtró «{leaked}»: {json}");
        }
        let exception = &clean.exception.values[0];
        assert_eq!(exception.value.as_deref(), Some("no existe \"…\""));
        let frames = &exception.stacktrace.as_ref().unwrap().frames;
        assert_eq!(frames.len(), 2, "sin la maquinaria del panic");
        assert_eq!(frames[0].in_app, Some(false));
        let frame = &frames[1];
        assert_eq!(frame.in_app, Some(true));
        assert_eq!(
            frame.filename.as_deref(),
            Some("crates/workspace/src/tabs.rs")
        );
        assert_eq!(frame.lineno, Some(12));
        assert_eq!(clean.release.as_deref(), Some("freekraken@1.0.0"));
        assert!(json.contains("x86_64") && json.contains("Linux"));
    }
}
