//! Mide la carga del grafo en un repo grande (aceptación de la Fase 1).
//!
//! Reproduce lo que hace la app al abrir un repo: abrir con gitoxide, leer
//! las refs, recorrer los primeros commits en orden topológico y calcular el
//! layout de carriles; luego, con `--all`, el historial completo.
//!
//! ```text
//! cargo run --release -p freekraken-repo-state --example graph_bench -- <repo> [--all] [--runs N]
//! ```
//!
//! `scripts/bench-graph.sh` prepara un clon de linux.git y lo ejecuta.

#![allow(
    clippy::print_stdout,
    reason = "herramienta de consola: los resultados van a la salida estándar"
)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use freekraken_git::{LogQuery, RepoReader as _};
use freekraken_git_gix::GixRepo;
use freekraken_graph::{GraphLayout, Node};
use freekraken_repo_state::{SnapshotOptions, build_snapshot};

struct Args {
    repo: PathBuf,
    all: bool,
    runs: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut repo = None;
    let mut all = false;
    let mut runs = 3;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--all" => all = true,
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--runs necesita un número")?;
            }
            _ if repo.is_none() => repo = Some(PathBuf::from(arg)),
            other => return Err(format!("argumento desconocido: {other}")),
        }
    }
    Ok(Args {
        repo: repo.ok_or("uso: graph_bench <repo> [--all] [--runs N]")?,
        all,
        runs: runs.max(1),
    })
}

/// Ejecuta `f` `runs` veces y devuelve la mediana y el último resultado.
fn measure<T>(runs: usize, mut f: impl FnMut() -> T) -> (Duration, T) {
    let mut times = Vec::with_capacity(runs);
    let mut last = None;
    for _ in 0..runs {
        let start = Instant::now();
        last = Some(f());
        times.push(start.elapsed());
    }
    times.sort();
    (
        times[times.len() / 2],
        last.expect("al menos una ejecución"),
    )
}

fn row(label: &str, time: Duration, detail: &str) {
    println!(
        "{label:<40} {:>10.1} ms  {detail}",
        time.as_secs_f64() * 1000.
    );
}

/// Layout de carriles de una lista de commits; devuelve el ancho máximo.
fn layout(commits: &[freekraken_git::CommitInfo]) -> usize {
    let mut graph = GraphLayout::new();
    let mut widest = 0;
    for commit in commits {
        let row = graph.push(&Node {
            id: commit.oid,
            parents: commit.parents.clone(),
        });
        widest = widest.max(usize::from(row.width));
    }
    widest
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;
    let cancel = AtomicBool::new(false);
    let limit = SnapshotOptions::default().commit_limit;
    println!(
        "Repo: {} · mediana de {} ejecuciones",
        args.repo.display(),
        args.runs
    );

    let (time, reader) = measure(args.runs, || GixRepo::discover(&args.repo));
    let reader = reader?;
    row("Abrir el repo (gix)", time, "");

    let (time, refs) = measure(args.runs, || reader.refs());
    let refs = refs?;
    let tips = refs.tips();
    row(
        "Leer refs",
        time,
        &format!("{} puntas de rama, remoto o tag", tips.len()),
    );

    let first_page = LogQuery {
        tips: tips.clone(),
        limit: Some(limit + 1),
    };
    row(
        "¿Hay commit-graph?",
        Duration::ZERO,
        if reader.has_commit_graph() {
            "sí"
        } else {
            "no"
        },
    );
    let (time, commits) = measure(args.runs, || reader.log(&first_page, &cancel));
    let commits = commits?;
    row(
        &format!("Primeros {limit} commits (orden topológico)"),
        time,
        "",
    );
    let (time, quick) = measure(args.runs, || reader.log_quick(&first_page, &cancel));
    let (_, exact) = quick?;
    row(
        &format!("Primeros {limit} commits (primera página)"),
        time,
        if exact {
            "orden exacto"
        } else {
            "aproximada, por fecha"
        },
    );
    let (time, widest) = measure(args.runs, || layout(&commits));
    row(
        &format!("Layout de {} filas", commits.len()),
        time,
        &format!("{widest} carriles como máximo"),
    );
    let (time, snapshot) = measure(args.runs, || {
        build_snapshot(&reader, &SnapshotOptions::default(), &cancel)
    });
    let snapshot = snapshot?;
    row(
        "Snapshot completo (lo que pinta la app)",
        time,
        &format!("{} filas", snapshot.rows.len()),
    );

    if args.all {
        // El historial completo se mide una sola vez: tarda y ocupa memoria.
        let everything = LogQuery { tips, limit: None };
        let (time, commits) = measure(1, || reader.log(&everything, &cancel));
        let commits = commits?;
        row(
            "Historial completo (orden topológico)",
            time,
            &format!("{} commits", commits.len()),
        );
        let (time, widest) = measure(1, || layout(&commits));
        row(
            "Layout del historial completo",
            time,
            &format!("{widest} carriles como máximo"),
        );
    }
    Ok(())
}
