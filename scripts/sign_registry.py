#!/usr/bin/env python3
"""Comprueba y firma el registro de plugins de FreeKraken.

Comprobaciones (también con --check, sin clave):
  - cada plugin está en registry/plugins/<inicial del autor>/<autor>/<nombre>/
    y su manifiesto coincide con esa ruta;
  - sha256.sum y la tabla [files] del manifiesto listan los mismos archivos
    con los mismos hashes, y no sobra ni falta ninguno;
  - index.toml y las carpetas coinciden (nombre, versión y autor).

Firma (con --key):
  - manifest.toml de cada plugin cuya firma falte o no sea válida, con el
    comentario de confianza «file:plugins/<ruta>/manifest.toml»;
  - index.toml y blocklist.toml, siempre, con «file:<archivo> serial:<n>
    timestamp:<segundos>»: el serial sube en uno y la fecha es la actual,
    así la app rechaza índices repetidos o viejos.

Solo usa la biblioteca estándar y el programa minisign.
"""

import argparse
import hashlib
import pathlib
import re
import subprocess
import sys
import time
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent / "registry"
SKIP = {"manifest.toml", "sha256.sum"}


def fail(message):
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def plugin_files(directory):
    files = {}
    for path in sorted(directory.rglob("*")):
        rel = path.relative_to(directory).as_posix()
        if not path.is_file() or rel in SKIP or rel.endswith(".minisig"):
            continue
        if any(part.startswith(".") for part in path.relative_to(directory).parts):
            fail(f"{directory}: archivo oculto {rel}")
        files[rel] = sha256(path)
    return files


def read_sums(path):
    sums = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            digest, name = line.split("  ", 1)
            sums[name] = digest
    return sums


def check_plugin(manifest_path):
    directory = manifest_path.parent
    rel = directory.relative_to(ROOT / "plugins").as_posix()
    manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    name, author = manifest.get("name", ""), manifest.get("author", "")
    shard = author[:1].lower() if author[:1].isascii() and author[:1].isalpha() else "_"
    expected = f"{shard}/{author}/{name}"
    if rel != expected:
        fail(f"{rel}: debería estar en plugins/{expected}")
    present = plugin_files(directory)
    sums_path = directory / "sha256.sum"
    if not sums_path.is_file():
        fail(f"{rel}: falta sha256.sum (usa freekraken plugin pack)")
    if read_sums(sums_path) != present:
        fail(f"{rel}: sha256.sum no coincide con los archivos")
    if manifest.get("files", {}) != present:
        fail(f"{rel}: [files] del manifiesto no coincide con los archivos")
    return rel, manifest


def check_index(plugins):
    index = tomllib.loads((ROOT / "index.toml").read_text(encoding="utf-8"))
    entries = index.get("plugins", {})
    for rel, manifest in plugins.items():
        entry = entries.get(manifest["name"])
        if entry is None:
            fail(f"{manifest['name']} no está en index.toml")
        for field in ("version", "author"):
            if entry.get(field) != manifest.get(field):
                fail(f"{manifest['name']}: {field} distinto en index.toml y en {rel}")
    names = {m["name"] for m in plugins.values()}
    for name in entries:
        if name not in names:
            fail(f"index.toml nombra {name}, que no está en plugins/")
    tomllib.loads((ROOT / "blocklist.toml").read_text(encoding="utf-8"))


def minisign(*args):
    return subprocess.run(["minisign", *args], check=False, capture_output=True, text=True)


def signature_ok(path, public_key, comment):
    if not pathlib.Path(f"{path}.minisig").is_file():
        return False
    result = minisign("-V", "-p", public_key, "-x", f"{path}.minisig", "-m", str(path))
    return result.returncode == 0 and comment in result.stdout.split()


def sign(path, secret_key, comment):
    # -x explícito: minisign 2 usa otra extensión por defecto.
    result = minisign("-S", "-s", secret_key, "-x", f"{path}.minisig", "-m", str(path), "-t", comment)
    if result.returncode != 0:
        fail(f"no se pudo firmar {path}: {result.stderr.strip()}")


def last_serial(path):
    signature = pathlib.Path(f"{path}.minisig")
    if not signature.is_file():
        return 0
    match = re.search(r"serial:(\d+)", signature.read_text(encoding="utf-8"))
    return int(match.group(1)) if match else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="solo comprobar")
    parser.add_argument("--key", help="clave secreta de minisign")
    parser.add_argument("--pub", default=str(ROOT.parent / "minisign.pub"), help="clave pública")
    args = parser.parse_args()

    plugins = dict(check_plugin(p) for p in sorted((ROOT / "plugins").glob("*/*/*/manifest.toml")))
    check_index(plugins)
    print(f"{len(plugins)} plugins comprobados")
    if args.check:
        return
    if not args.key:
        fail("hace falta --key (o --check)")

    for rel in plugins:
        manifest = ROOT / "plugins" / rel / "manifest.toml"
        comment = f"file:plugins/{rel}/manifest.toml"
        if not signature_ok(manifest, args.pub, comment):
            sign(manifest, args.key, comment)
            print(f"firmado {rel}")

    now = int(time.time())
    for name in ("index.toml", "blocklist.toml"):
        path = ROOT / name
        serial = last_serial(path) + 1
        sign(path, args.key, f"file:{name} serial:{serial} timestamp:{now}")
        if not signature_ok(path, args.pub, f"serial:{serial}"):
            fail(f"la firma de {name} no se puede comprobar con {args.pub}")
        print(f"firmado {name} (serial {serial})")


if __name__ == "__main__":
    main()
