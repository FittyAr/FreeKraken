"""Saca las capturas de la galería. Uso: python capture.py <carpeta de make_repo.sh> <carpeta de salida>.

Las coordenadas son relativas a la ventana de 1600 × 1000 al 100 % de escala, con la interfaz de FreeKraken 1.0.1.
Si la interfaz cambia, revisar cada captura y ajustar las coordenadas.
"""
import os, sys
from pathlib import Path
import kde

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


def shot(name):
    kde.place()
    kde.shot(str(shots / f"{name}.png"))


dark = settings("data-dark", "dark", "en")
kde.start(dark, repo, merge)
i = kde.Input()
kde.place()
i.click(981, 104); i.move(1300, 990); shot("conflicts")          # pestaña aurora-merge: Resolver
i.click(258, 17); i.click(720, 202); i.move(1300, 990); shot("graph")
i.click(1300, 353); i.type("Add imperial units to the settings")
i.click(620, 147); i.click(1250, 196); i.move(760, 990); shot("staging")
i.click(1250, 220); i.click(1080, 92); i.move(760, 990); shot("split")
i.click(1005, 92); i.key("esc"); i.click(700, 202)
i.key("ctrl+shift+p", wait=0.8); i.move(1300, 700); shot("palette")
i.key("esc"); i.key("esc")
i.right(640, 286); shot("menu"); i.key("esc")
i.right(640, 510); i.click(760, 731, wait=1.2)                     # Rebase interactivo desde «Bump version»
i.click(1045, 238); i.click(987, 270); i.move(1300, 900); shot("rebase")
i.click(1018, 444)
i.click(700, 734); i.click(1250, 338); i.click(912, 92); i.move(1300, 990); shot("history")
i.click(330, 92); i.click(944, 92); i.move(1300, 990); shot("blame")
i.close()

kde.start(dark, repo)
i = kde.Input()
kde.place()
i.click(700, 202); i.click(668, 54, wait=1.5)
i.type("git log --oneline --graph --all -14\n", wait=0.8)
i.type("git status -sb\n", wait=0.8)
i.move(1300, 120); shot("terminal")
i.close()

kde.start(settings("data-light", "light", "en"), repo)
i = kde.Input()
kde.place()
i.click(700, 510); i.move(1300, 990); shot("light")
i.close()

kde.start(settings("data-es", "dark", "es"), repo)
i = kde.Input()
kde.place()
i.click(620, 147); i.click(1300, 353); i.type("Unidades imperiales en los ajustes")
i.move(1300, 990); shot("spanish")
i.close()
os.system("pkill -x freekraken")
