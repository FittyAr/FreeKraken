//! Mide los fotogramas por segundo en una pantalla real: abre la ventana de
//! la app con un repo y desplaza el grafo con eventos de rueda, uno por
//! fotograma, mientras apunta cuánto pasa entre un fotograma y el siguiente.
//! Cuenta todo el camino: eventos, render, GPU y compositor.
//!
//! ```text
//! cargo run --release -p freekraken-workspace --example frame_rate -- <repo> [--all] [--frames N]
//! ```
//!
//! Con `--all`, repite la medida con el historial completo («Cargar todo»).
//! La ventana tiene que quedar a la vista: el compositor frena las tapadas.
//! Usa datos temporales y no toca los de la app. `scripts/bench-frames.sh`
//! prepara linux.git y lo ejecuta.

#![allow(
    clippy::print_stdout,
    reason = "herramienta de consola: los resultados van a la salida estándar"
)]

extern crate gpui_kit as gpui;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use freekraken_settings::Settings;
use freekraken_workspace::{Services, Workspace};
use gpui::component::TitleBar;
use gpui::{
    AnyWindowHandle, AppContext as _, AsyncApp, Bounds, Entity, PlatformInput, ScrollDelta,
    ScrollEvent, Window, WindowBounds, WindowOptions, point, px, size,
};

/// Filas por fotograma de cada pasada: rueda normal, rápida y a saltos.
const SPEEDS: [(&str, usize); 3] = [("normal", 3), ("rápido", 30), ("a saltos", 1000)];
/// 60 fps.
const TARGET: Duration = Duration::from_micros(16_667);

struct Args {
    repo: PathBuf,
    all: bool,
    frames: usize,
}

fn parse_args() -> Result<Args, String> {
    let (mut repo, mut all, mut frames) = (None, false, 600);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--all" => all = true,
            "--frames" => {
                frames = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .filter(|n| *n > 10)
                    .ok_or("--frames necesita un número mayor que 10")?;
            }
            _ if repo.is_none() => repo = Some(PathBuf::from(arg)),
            other => return Err(format!("argumento desconocido: {other}")),
        }
    }
    Ok(Args {
        repo: repo.ok_or("falta la ruta del repo")?,
        all,
        frames,
    })
}

/// Una pasada: desplaza `rows` filas por fotograma, de ida y vuelta.
struct Pass {
    workspace: Entity<Workspace>,
    rows: usize,
    total: usize,
    frames: usize,
    down: bool,
    last: Option<Instant>,
    intervals: Vec<Duration>,
    /// Filas recorridas de verdad, para comprobar que el grafo se movió.
    travelled: f32,
    first_row: f32,
    done: Option<futures::channel::oneshot::Sender<Outcome>>,
}

struct Outcome {
    intervals: Vec<Duration>,
    travelled: f32,
}

fn step(pass: Rc<RefCell<Pass>>, window: &mut Window, cx: &mut gpui::App) {
    let now = Instant::now();
    let delta = {
        let mut p = pass.borrow_mut();
        if let Some(last) = p.last.replace(now) {
            p.intervals.push(now - last);
        }
        let graph = p.workspace.read(cx).active_graph();
        let visible = graph.and_then(|g| g.read(cx).visible_rows());
        if let Some(visible) = visible {
            p.travelled += (visible.start - p.first_row).abs();
            p.first_row = visible.start;
            #[allow(clippy::cast_precision_loss, reason = "basta la precisión de f32")]
            let end = p.total as f32 - 1.0;
            if visible.end >= end {
                p.down = false;
            } else if visible.start <= 0.0 {
                p.down = true;
            }
        }
        if p.intervals.len() >= p.frames {
            let outcome = Outcome {
                intervals: std::mem::take(&mut p.intervals),
                travelled: p.travelled,
            };
            if let Some(done) = p.done.take() {
                let _ = done.send(outcome);
            }
            return;
        }
        #[allow(clippy::cast_precision_loss, reason = "pocas filas")]
        let rows = p.rows as f32 * 28.0;
        if p.down { -rows } else { rows }
    };
    let center = window.viewport_size();
    let event = ScrollEvent {
        position: point(center.width / 2.0, center.height / 2.0),
        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
        ..Default::default()
    };
    window.dispatch_event(PlatformInput::Scroll(event), cx);
    window.on_next_frame(move |window, cx| step(pass, window, cx));
}

fn report(name: &str, outcome: &Outcome, refresh: Duration) {
    // Los primeros fotogramas arrancan la caché de glifos y avatares.
    let mut sorted = outcome.intervals[5..].to_vec();
    sorted.sort();
    let at = |p: usize| sorted[(sorted.len() - 1) * p / 100].as_secs_f64() * 1000.0;
    let total: Duration = sorted.iter().sum();
    #[allow(clippy::cast_precision_loss, reason = "pocos fotogramas")]
    let count = sorted.len() as f64;
    // Margen de medio refresco: el compositor no es un reloj exacto.
    let late = sorted.iter().filter(|d| **d > refresh * 3 / 2).count();
    let slow = sorted.iter().filter(|d| **d > TARGET + refresh / 2).count();
    println!(
        "  {name:<9} {:6.1} fps · p50 {:5.1} ms · p95 {:5.1} · p99 {:5.1} · máx {:5.1} · \
         refrescos perdidos {late} · por debajo de 60 fps {slow} de {count} · {:.0} filas",
        count / total.as_secs_f64(),
        at(50),
        at(95),
        at(99),
        at(100),
        outcome.travelled,
    );
}

/// Espera a que el grafo tenga más de `min` filas y devuelve cuántas.
async fn wait_rows(workspace: &Entity<Workspace>, min: usize, cx: &mut AsyncApp) -> Option<usize> {
    for _ in 0..1800 {
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
        let rows = cx.update(|cx| {
            let repo = workspace.read(cx).active_repo()?;
            let repo = repo.read(cx);
            repo.snapshot().map(|s| s.items.len())
        });
        if let Some(rows) = rows.filter(|rows| *rows > min) {
            return Some(rows);
        }
    }
    None
}

async fn measure(
    handle: AnyWindowHandle,
    workspace: Entity<Workspace>,
    args: Args,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let mut rows = wait_rows(&workspace, 0, cx)
        .await
        .ok_or_else(|| anyhow::anyhow!("el repo no se cargó"))?;
    for all in [false, true] {
        if all {
            if !args.all {
                break;
            }
            let start = Instant::now();
            cx.update(|cx| {
                if let Some(repo) = workspace.read(cx).active_repo() {
                    repo.update(cx, freekraken_repo_state::Repository::load_all);
                }
            });
            rows = match wait_rows(&workspace, rows, cx).await {
                Some(rows) => rows,
                None => break,
            };
            println!("Historial completo cargado en {:.1?}", start.elapsed());
        }
        // Lo que quede de la carga (estado, avatares) no es desplazamiento.
        cx.background_executor().timer(Duration::from_secs(2)).await;
        let refresh = handle.update(cx, |_, window, cx| window.refresh_interval(cx))?;
        let refresh = refresh.unwrap_or(TARGET);
        println!(
            "{rows} filas, pantalla a {:.0} Hz:",
            1.0 / refresh.as_secs_f64()
        );
        for (name, speed) in SPEEDS {
            if speed * 2 > rows {
                continue;
            }
            let (tx, rx) = futures::channel::oneshot::channel();
            let pass = Rc::new(RefCell::new(Pass {
                workspace: workspace.clone(),
                rows: speed,
                total: rows,
                frames: args.frames,
                down: true,
                last: None,
                intervals: Vec::new(),
                travelled: 0.0,
                first_row: 0.0,
                done: Some(tx),
            }));
            handle.update(cx, |_, window, _| {
                window.on_next_frame(move |window, cx| step(pass, window, cx));
                window.refresh();
            })?;
            report(name, &rx.await?, refresh);
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => anyhow::bail!("{err}\nUso: frame_rate <repo> [--all] [--frames N]"),
    };
    let repo = args.repo.canonicalize()?;
    let dir = tempfile::tempdir()?;
    let services = Services::for_tests(dir.path())?;
    let app = gpui::application().with_assets(freekraken_ui::FreeKrakenAssets);
    app.run(move |cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1600.), px(960.)),
                cx,
            ))),
            ..TitleBar::window_options()
        };
        let opened = gpui::open_window(options, cx, move |window, cx| {
            cx.new(|cx| Workspace::new(services, Settings::default(), window, cx))
        });
        let (handle, workspace) = match opened {
            Ok(opened) => opened,
            Err(err) => {
                println!("No se pudo abrir la ventana: {err:#}");
                cx.quit();
                return;
            }
        };
        cx.activate(true);
        let opening = handle.update(cx, |_, window, cx| {
            workspace.update(cx, |w, cx| w.open_paths(vec![repo], window, cx));
        });
        if opening.is_err() {
            cx.quit();
            return;
        }
        cx.spawn(async move |cx| {
            if let Err(err) = measure(handle, workspace, args, cx).await {
                println!("Error: {err:#}");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    drop(dir);
    Ok(())
}
