#!/usr/bin/env bash
# Mide los fotogramas por segundo del grafo en pantalla con linux.git.
#
# Uso: scripts/bench-frames.sh [carpeta] [opciones de frame_rate]
#
# Clona linux.git solo con commits (como scripts/bench-graph.sh) en la carpeta
# indicada (por defecto, target/bench) y abre la ventana de la app, que
# desplaza el grafo sola: con los primeros commits y con el historial completo.
# La sesión tiene que estar desbloqueada y la ventana a la vista.
set -euo pipefail

cd "$(dirname "$0")/.."
dest="${1:-target/bench}"
shift || true
mkdir -p "$dest"
repo="$(cd "$dest" && pwd)/linux.git"

if [ ! -d "$repo" ]; then
    echo "Clonando linux.git (solo commits) en $repo…"
    git clone --bare --filter=tree:0 https://github.com/torvalds/linux.git "$repo"
    git -C "$repo" commit-graph write --reachable
fi

cargo build --release -p freekraken-workspace --example frame_rate
"${CARGO_TARGET_DIR:-target}/release/examples/frame_rate" "$repo" --all "$@"
