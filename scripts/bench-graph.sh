#!/usr/bin/env bash
# Mide la carga y el layout del grafo en linux.git (aceptación de la Fase 1).
#
# Uso: scripts/bench-graph.sh [carpeta] [--all]
#
# Clona linux.git solo con commits (`--filter=tree:0`, bare, ~850 MB) en la
# carpeta indicada (por defecto, una temporal) y ejecuta el ejemplo
# `graph_bench` en release dos veces: sin el archivo commit-graph y con él
# (`git commit-graph write`, lo que haría `git maintenance` o `git gc`).
# El grafo solo lee commits, así que no hacen falta árboles ni blobs.
set -euo pipefail

dest="${1:-$(mktemp -d)}"
shift || true
mkdir -p "$dest"
dest="$(cd "$dest" && pwd)"
repo="$dest/linux.git"

if [ ! -d "$repo" ]; then
    echo "Clonando linux.git (solo commits) en $repo…"
    git clone --bare --filter=tree:0 https://github.com/torvalds/linux.git "$repo"
fi
echo "Commits: $(git -C "$repo" rev-list --count --all)"

cd "$(dirname "$0")/.."
cargo build --release -p freekraken-repo-state --example graph_bench
bench="${CARGO_TARGET_DIR:-target}/release/examples/graph_bench"

echo
echo "== Sin commit-graph =="
rm -f "$repo/objects/info/commit-graph"
rm -rf "$repo/objects/info/commit-graphs"
"$bench" "$repo" "$@"

echo
echo "== Con commit-graph =="
git -C "$repo" commit-graph write --reachable
"$bench" "$repo" "$@"

echo
echo "Referencia: git rev-list --topo-order"
time git -C "$repo" rev-list --topo-order --all --max-count=2000 > /dev/null
