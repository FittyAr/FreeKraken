"""Pantalla virtual para las capturas: KWin sin pantalla + Xwayland de 1600 × 1000, con ratón y teclado por XTEST.

No toca el escritorio del usuario: se puede seguir trabajando mientras corre.
"""
import os, subprocess, time
from Xlib import XK, X, display
from Xlib.ext import xtest

NUMBER = os.environ.get("SHOWCASE_DISPLAY", ":89")
APP = os.environ.get("FREEKRAKEN", "freekraken")
W, H = 1600, 1000
NAMES = {" ": "space", "-": "minus", "\n": "Return", "ctrl": "Control_L", "shift": "Shift_L", "esc": "Escape"}


class Screen:
    """Levanta la pantalla virtual y la app dentro de ella."""

    def __init__(self):
        quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        sock = f"showcase-{os.getpid()}"
        self.procs = [subprocess.Popen(["kwin_wayland", "--virtual", "--width", str(W), "--height", str(H),
                                        "--no-lockscreen", "--socket", sock], **quiet)]
        time.sleep(4)
        self.procs.append(subprocess.Popen(
            ["Xwayland", NUMBER, "-geometry", f"{W}x{H}", "-fullscreen", "-noreset"],
            env={**os.environ, "WAYLAND_DISPLAY": sock}, **quiet))
        time.sleep(3)
        self.d = display.Display(NUMBER)
        self.app = None

    def start(self, data, *repos):
        """(Re)lanza la app con su carpeta de datos y la ajusta al tamaño de la pantalla."""
        self.stop()
        env = {k: v for k, v in os.environ.items() if k != "WAYLAND_DISPLAY"}
        self.app = subprocess.Popen([APP, "--data-dir", data, *repos], env={**env, "DISPLAY": NUMBER},
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(6)
        # Se reconecta: KWin envía el mapa de teclado al dar el foco y el de la conexión anterior queda viejo.
        self.d.close()
        self.d = display.Display(NUMBER)
        for w in self.d.screen().root.query_tree().children:
            if w.get_attributes().map_state and w.get_geometry().width > 400:
                w.configure(x=0, y=0, width=W, height=H)
        self.d.sync()
        time.sleep(1.5)

    def stop(self):
        if self.app:
            self.app.terminate()
            self.app.wait()
            self.app = None

    def close(self):
        self.stop()
        self.d.close()
        for p in reversed(self.procs):
            p.terminate()
            p.wait()

    def _fake(self, kind, code=0, wait=0.04, **kw):
        xtest.fake_input(self.d, kind, code, **kw)
        self.d.sync()
        time.sleep(wait)

    def move(self, x, y, wait=0.3):
        self._fake(X.MotionNotify, x=x, y=y, wait=wait)

    def click(self, x, y, button=1, wait=1.2):
        self.move(x, y, 0.1)
        self._fake(X.ButtonPress, button)
        self._fake(X.ButtonRelease, button, wait)

    def right(self, x, y, wait=1.0):
        self.click(x, y, 3, wait)

    def _code(self, name):
        return self.d.keysym_to_keycode(XK.string_to_keysym(NAMES.get(name, name)))

    def key(self, combo, wait=0.8):
        codes = [self._code(p) for p in combo.split("+")]
        for c in codes:
            self._fake(X.KeyPress, c, 0.02)
        for c in reversed(codes):
            self._fake(X.KeyRelease, c, 0.02)
        time.sleep(wait)

    def type(self, text, wait=0.6):
        for ch in text:
            self.key(f"shift+{ch.lower()}" if ch.isupper() else ch, 0)
        time.sleep(wait)

    def shot(self, path, x=1300, y=992):
        """Captura. El ratón se mueve dos veces porque Xwayland va un fotograma por detrás."""
        self.move(x, y, 0.5)
        self.move(x - 10, y - 4, 0.7)
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "x11grab", "-video_size", f"{W}x{H}",
                        "-i", NUMBER, "-frames:v", "1", path], check=True)
