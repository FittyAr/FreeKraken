"""Saca las capturas de la galería. Uso: python capture.py <carpeta de make_repo.sh> <carpeta de salida>.

Las coordenadas son relativas a la ventana de 1600 × 1000 al 100 % de escala, con la interfaz posterior a la 0.4.0.
Si la interfaz cambia, revisar cada captura y ajustar las coordenadas.
"""
import sys
from pathlib import Path
from virtual import Screen

out, shots = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
shots.mkdir(parents=True, exist_ok=True)
here = Path(__file__).resolve().parent
repo, merge = str(out / "aurora"), str(out / "aurora-merge")


def settings(name, theme, locale):
    """Carpeta de datos con ajustes fijos: sin bienvenida, sin aviso de telemetría y con la shell de demo."""
    data = out / name
    (data / "config").mkdir(parents=True, exist_ok=True)
    (data / "config" / "settings.toml").write_text(f'''[general]
locale = "{locale}"
onboarded = true
restore_tabs = false

[appearance]
theme = "{theme}"

[updates]
check = false

[git]
spell_check = false

[terminal]
shell = "{here / 'demo-shell'}"
panel_height = 360.0

[privacy]
remote_avatars = false

[privacy.telemetry]
enabled = false
decided_at = "2026-12-01T00:00:00Z"

[privacy.crash_reports]
enabled = false
decided_at = "2026-12-01T00:00:00Z"
''')
    return str(data)


def shot(name, *mouse):
    i.shot(str(shots / f"{name}.png"), *mouse)


i = Screen()
try:
    dark = settings("data-dark", "dark", "en")
    i.start(dark, repo, merge)                                      # queda al frente aurora-merge
    i.click(996, 103)                                               # Resolver
    i.click(998, 300); i.click(1058, 440); shot("conflicts")
    i.key("esc"); i.click(262, 17); i.click(700, 190); shot("graph")
    i.key("ctrl+shift+p"); shot("palette", 1310, 714); i.key("esc")
    i.click(700, 146); i.click(1300, 351); i.type("Add imperial units to the settings")
    i.click(1260, 196); shot("staging")
    i.click(1260, 220); i.click(667, 122); shot("split")
    i.click(530, 122); i.key("esc")
    i.right(640, 510); shot("menu", 705, 974)
    i.click(760, 731); i.click(1045, 293); i.click(949, 261); shot("rebase")
    i.key("esc"); i.click(700, 734); i.click(1260, 354)             # «Fix wind direction rounding» › src/api.rs
    i.click(464, 122); shot("history")
    i.key("esc"); i.click(496, 122); shot("blame")

    i.start(dark, repo)
    i.click(700, 202); i.click(856, 54, wait=2.5)
    i.type("git log --oneline --graph --all -14\n", wait=1)
    i.type("git status -sb\n", wait=1); shot("terminal")

    i.start(settings("data-light", "light", "en"), repo)
    i.click(700, 510); shot("light")

    i.start(settings("data-es", "dark", "es"), repo)
    i.click(700, 146); i.click(1300, 351); i.type("Unidades imperiales en los ajustes"); shot("spanish")
finally:
    i.close()
