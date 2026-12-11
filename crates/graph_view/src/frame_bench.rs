//! Coste por fotograma del grafo al desplazarse (aceptación de la Fase 1:
//! «desplazamiento a 60 fps»).
//!
//! Sin pantalla no se puede medir la tasa real de refresco, pero sí lo que
//! cuesta en CPU producir cada fotograma: render, layout, prepaint y paint de
//! la vista en una ventana de test, con la lista desplazada unas filas más en
//! cada fotograma. A 60 fps hay 16,7 ms por fotograma para todo (incluida la
//! GPU), así que el objetivo es quedarse muy por debajo.
//!
//! El test normal hace pocos fotogramas para comprobar que funciona. Para
//! medir de verdad (en release, que es lo que cuenta):
//!
//! ```text
//! FREEKRAKEN_FRAME_BENCH=600 cargo test --release -p freekraken-graph-view \
//!     frame_cost -- --nocapture
//! ```

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use freekraken_repo_state::Repository;
use freekraken_settings::GraphSettings;
use freekraken_test_support::TestRepo;
use gpui::{AppContext as _, TestAppContext, point, px};

use crate::{AvatarStore, GraphView};

/// Historial sintético con ramas que se abren y se fusionan: `commits`
/// commits en total, repartidos en `lanes` ramas vivas a la vez.
fn synthetic_history(repo: &TestRepo, commits: usize, lanes: usize) {
    let mut stream = String::new();
    let mut mark = 0usize;
    // Última marca de cada rama.
    let mut tips: Vec<Option<usize>> = vec![None; lanes];
    let mut time = 1_600_000_000u64;
    for n in 0..commits {
        let lane = n % lanes;
        mark += 1;
        time += 60;
        let parent = tips[lane];
        // Cada tanto, la rama se fusiona con la de al lado.
        let other = (n % 7 == 0 && lane > 0).then(|| tips[lane - 1]).flatten();
        let message = format!("Commit {n} en la rama {lane}");
        let _ = write!(
            stream,
            "commit refs/heads/rama-{lane}\nmark :{mark}\n\
             author Ana <ana@example.com> {time} +0000\n\
             committer Ana <ana@example.com> {time} +0000\n\
             data {}\n{message}\n",
            message.len()
        );
        if let Some(p) = parent.or(if lane > 0 { tips[0] } else { None }) {
            let _ = writeln!(stream, "from :{p}");
        }
        if let Some(o) = other {
            let _ = writeln!(stream, "merge :{o}");
        }
        let content = format!("{n}\n");
        let _ = write!(
            stream,
            "M 644 inline f{lane}.txt\ndata {}\n{content}\n",
            content.len()
        );
        tips[lane] = Some(mark);
    }
    let mut child = Command::new("git")
        .args(["fast-import", "--quiet"])
        .current_dir(repo.path())
        .envs(repo.isolated_env())
        .stdin(Stdio::piped())
        .spawn()
        .expect("git fast-import");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stream.as_bytes())
        .expect("escribir el historial");
    assert!(child.wait().expect("git fast-import").success());
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "posición en la lista ordenada"
    )]
    let ix = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[ix]
}

/// Lo que el dibujo toma ya calculado (filas marcadas del minimapa y autores
/// del filtro) sigue a la selección y al historial.
#[gpui::test]
fn cached_rows_and_authors_follow_the_repo(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a", "Uno");
    let first = repo.head().parse().expect("oid");
    repo.commit("a.txt", "b", "Dos");
    let reader: Arc<dyn freekraken_git::RepoReader> =
        Arc::new(freekraken_git_gix::GixRepo::discover(repo.path()).expect("repo"));
    cx.update(|cx| {
        freekraken_ui::init(cx);
        crate::init(cx);
    });
    let avatars_dir = tempfile::tempdir().expect("tempdir");
    let repository = cx.new(|cx| {
        let mut r = Repository::new(reader, false, cx);
        r.reload(cx);
        r
    });
    cx.run_until_parked();
    let avatars = cx.new(|_| AvatarStore::new(avatars_dir.path().to_path_buf(), false, false));
    let shown = repository.clone();
    let (view, cx) = cx.add_window_view(move |window, cx| {
        let settings = GraphSettings::default();
        GraphView::new(shown, px(28.), settings, avatars, window, cx)
    });
    cx.run_until_parked();
    let marked = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |v, cx| {
            let repo = v.repo.read(cx);
            v.marked_rows(repo.snapshot().expect("historial"), repo.selected())
        })
    };
    let people = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |v, _| {
            let names = v.authors.0.iter().map(|a| a.label.clone());
            names.collect::<Vec<_>>()
        })
    };
    assert_eq!(people(cx).len(), 1);
    repository.update(cx, |r, cx| {
        r.select(freekraken_repo_state::NodeId::Commit(first), cx);
    });
    assert_eq!(marked(cx), (Some(0), Some(1)));

    repo.git(&[
        "commit",
        "--quiet",
        "--allow-empty",
        "--author",
        "Eva <eva@example.com>",
        "-m",
        "Tres",
    ]);
    repository.update(cx, Repository::reload);
    cx.run_until_parked();
    assert_eq!(marked(cx), (Some(0), Some(2)));
    assert!(people(cx).contains(&"Eva".to_owned()));
}

#[gpui::test]
fn frame_cost(cx: &mut TestAppContext) {
    let frames: usize = std::env::var("FREEKRAKEN_FRAME_BENCH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let repo = TestRepo::new();
    synthetic_history(&repo, 3000, 12);
    let reader: Arc<dyn freekraken_git::RepoReader> =
        Arc::new(freekraken_git_gix::GixRepo::discover(repo.path()).expect("repo"));

    cx.update(|cx| {
        freekraken_ui::init(cx);
        crate::init(cx);
    });
    let avatars_dir = tempfile::tempdir().expect("tempdir");
    let repository = cx.new(|cx| {
        let mut r = Repository::new(reader, false, cx);
        r.reload(cx);
        r
    });
    cx.run_until_parked();
    let rows = repository.read_with(cx, |r, _| r.snapshot().map_or(0, |s| s.items.len()));
    assert!(rows >= 2000, "se cargó la primera página ({rows} filas)");

    let avatars = cx.new(|_| AvatarStore::new(avatars_dir.path().to_path_buf(), false, false));
    let row_height = px(28.);
    let (view, cx) = cx.add_window_view(move |window, cx| {
        GraphView::new(
            repository,
            row_height,
            GraphSettings::default(),
            avatars,
            window,
            cx,
        )
    });
    cx.run_until_parked();

    let mut times = Vec::with_capacity(frames);
    for frame in 0..frames {
        // Tres filas por fotograma: un desplazamiento rápido con la rueda.
        #[allow(clippy::cast_precision_loss, reason = "pocos fotogramas")]
        let y = row_height * (frame as f32 * 3.0);
        view.update(cx, |v, _| {
            v.scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), -y));
        });
        let elapsed = cx.update(|window, cx| {
            window.refresh();
            let start = Instant::now();
            let arena = window.draw(cx);
            let elapsed = start.elapsed();
            arena.clear(cx);
            elapsed
        });
        times.push(elapsed);
    }
    times.sort();
    let total: Duration = times.iter().sum();
    #[allow(clippy::cast_possible_truncation, reason = "pocos fotogramas")]
    let mean = total / times.len().max(1) as u32;
    let (p50, p95, max) = (
        percentile(&times, 0.5),
        percentile(&times, 0.95),
        times[times.len() - 1],
    );
    #[allow(clippy::print_stdout, reason = "resultado del benchmark")]
    {
        println!(
            "Grafo, {rows} filas, {frames} fotogramas: media {mean:?}, p50 {p50:?}, p95 {p95:?}, máximo {max:?}"
        );
    }
    // Comprobación holgada para no fallar en máquinas cargadas: incluso en
    // debug, un fotograma no puede tardar segundos.
    assert!(
        max < Duration::from_secs(2),
        "fotograma demasiado lento: {max:?}"
    );
}
