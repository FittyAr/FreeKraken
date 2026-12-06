"""Automatiza una ventana en KDE Plasma (Wayland): KWin para la geometría,
uinput para el ratón y el teclado, y spectacle para las capturas."""
import os, subprocess, tempfile, time, uuid
from evdev import UInput, AbsInfo, ecodes as e

# Tamaño del escritorio completo (todas las pantallas) y posición de la ventana.
SCREEN_W, SCREEN_H = int(os.environ.get("SCREEN_W", 4480)), int(os.environ.get("SCREEN_H", 1080))
WIN_X, WIN_Y, WIN_W, WIN_H = 480, 40, 1600, 1000


def kwin(js):
    """Ejecuta un script de KWin y devuelve lo que envía con LOG(...) por D-Bus."""
    import dbus, dbus.service
    from dbus.mainloop.glib import DBusGMainLoop
    from gi.repository import GLib
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    name = dbus.service.BusName("ar.fitty.Showcase", bus)
    lines = []

    class Sink(dbus.service.Object):
        @dbus.service.method("ar.fitty.Showcase", in_signature="s", out_signature="")
        def Log(self, s):
            lines.append(str(s))

    sink = Sink(bus, "/")
    tag = uuid.uuid4().hex[:8]
    body = js.replace("LOG(", "callDBus('ar.fitty.Showcase', '/', 'ar.fitty.Showcase', 'Log', ")
    with tempfile.NamedTemporaryFile("w", suffix=".js", delete=False) as f:
        f.write(body)
        path = f.name
    proxy = bus.get_object("org.kde.KWin", "/Scripting")
    sid = bus.call_blocking("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "loadScript", "ss", (path, tag))
    bus.get_object("org.kde.KWin", f"/Scripting/Script{sid}").run(dbus_interface="org.kde.kwin.Script")
    loop = GLib.MainLoop()
    GLib.timeout_add(500, loop.quit)
    loop.run()
    proxy.unloadScript(tag, dbus_interface="org.kde.kwin.Scripting")
    os.unlink(path)
    sink.remove_from_connection()
    del name
    return lines


def place(match="FreeKraken"):
    """Mueve y redimensiona la ventana cuyo título contiene `match`, y la activa."""
    return kwin(f"""
for (const w of workspace.windowList()) {{
  if (w.normalWindow && (w.caption.indexOf('{match}') >= 0 || String(w.resourceClass).toLowerCase().indexOf('freekraken') >= 0)) {{
    w.frameGeometry = {{x: {WIN_X}, y: {WIN_Y}, width: {WIN_W}, height: {WIN_H}}};
    workspace.activeWindow = w;
    LOG(w.caption + ' | ' + w.resourceClass + ' | ' + JSON.stringify(w.frameGeometry));
  }}
}}""")


KEYS = {k[4:].lower(): v for k, v in e.ecodes.items() if k.startswith("KEY_") and isinstance(v, int) and 0 < v < 249}
KEYS.update({"ctrl": e.KEY_LEFTCTRL, "shift": e.KEY_LEFTSHIFT, "alt": e.KEY_LEFTALT, "esc": e.KEY_ESC,
             "enter": e.KEY_ENTER, "del": e.KEY_DELETE})
SHIFTED = {'"': "'", ':': ';', '?': '/', '!': '1', '@': '2', '#': '3', '(': '9', ')': '0', '_': '-', '+': '=',
           '<': ',', '>': '.', '{': '[', '}': ']', '|': '\\', '~': '`', '*': '8', '&': '7', '%': '5', '$': '4', '^': '6'}
CHARS = {' ': 'space', '-': os.environ.get('SHOWCASE_DASH_KEY', 'slash'), '=': 'equal', ',': 'comma', '.': 'dot', '/': 'slash', ';': 'semicolon',
         "'": 'apostrophe', '[': 'leftbrace', ']': 'rightbrace', '\\': 'backslash', '`': 'grave', '\n': 'enter'}


class Input:
    def __init__(self):
        caps = {
            e.EV_KEY: list(set(KEYS.values()) | {e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE}),
            e.EV_ABS: [(e.ABS_X, AbsInfo(0, 0, SCREEN_W - 1, 0, 0, 0)),
                       (e.ABS_Y, AbsInfo(0, 0, SCREEN_H - 1, 0, 0, 0))],
            e.EV_REL: [e.REL_WHEEL],
        }
        self.ui = UInput(caps, name="showcase-input")
        time.sleep(1.0)

    def close(self):
        self.ui.close()

    def move(self, x, y):
        """Coordenadas relativas a la ventana."""
        self.ui.write(e.EV_ABS, e.ABS_X, WIN_X + x)
        self.ui.write(e.EV_ABS, e.ABS_Y, WIN_Y + y)
        self.ui.syn()
        time.sleep(0.15)

    def click(self, x, y, button=e.BTN_LEFT, double=False, wait=0.6):
        self.move(x, y)
        for _ in range(2 if double else 1):
            self.ui.write(e.EV_KEY, button, 1); self.ui.syn(); time.sleep(0.05)
            self.ui.write(e.EV_KEY, button, 0); self.ui.syn(); time.sleep(0.08)
        time.sleep(wait)

    def right(self, x, y, wait=0.6):
        self.click(x, y, e.BTN_RIGHT, wait=wait)

    def drag(self, x1, y1, x2, y2, steps=20, wait=0.6):
        self.move(x1, y1)
        self.ui.write(e.EV_KEY, e.BTN_LEFT, 1); self.ui.syn(); time.sleep(0.15)
        for i in range(1, steps + 1):
            self.move(x1 + (x2 - x1) * i // steps, y1 + (y2 - y1) * i // steps)
        time.sleep(0.3)
        self.ui.write(e.EV_KEY, e.BTN_LEFT, 0); self.ui.syn()
        time.sleep(wait)

    def scroll(self, x, y, ticks):
        self.move(x, y)
        for _ in range(abs(ticks)):
            self.ui.write(e.EV_REL, e.REL_WHEEL, -1 if ticks > 0 else 1); self.ui.syn(); time.sleep(0.05)
        time.sleep(0.4)

    def key(self, combo, wait=0.5):
        codes = [KEYS[k] for k in combo.lower().split("+")]
        for c in codes:
            self.ui.write(e.EV_KEY, c, 1); self.ui.syn(); time.sleep(0.03)
        for c in reversed(codes):
            self.ui.write(e.EV_KEY, c, 0); self.ui.syn(); time.sleep(0.03)
        time.sleep(wait)

    def type(self, text, wait=0.4):
        for ch in text:
            if ch in SHIFTED:
                self.key("shift+" + CHARS.get(SHIFTED[ch], SHIFTED[ch]), wait=0)
            elif ch.isupper():
                self.key("shift+" + ch.lower(), wait=0)
            else:
                self.key(CHARS.get(ch, ch), wait=0)
            time.sleep(0.02)
        time.sleep(wait)


def shot(path):
    """Captura la ventana activa y recorta la sombra que agrega el compositor."""
    from PIL import Image
    tmp = path + ".raw.png"
    subprocess.run(["spectacle", "-b", "-n", "-a", "-o", tmp], check=True, timeout=30, capture_output=True)
    img = Image.open(tmp)
    mx, my = (img.width - WIN_W) // 2, (img.height - WIN_H) // 2
    img.crop((mx, my, mx + WIN_W, my + WIN_H)).convert("RGB").save(path)
    os.unlink(tmp)
    time.sleep(0.2)


def start(data_dir, *repos):
    subprocess.run(["pkill", "-x", "freekraken"], capture_output=True)
    time.sleep(0.8)
    exe = os.environ.get("FREEKRAKEN", "freekraken")
    subprocess.Popen([exe, "--data-dir", data_dir, "--new-instance", *repos],
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    time.sleep(3.5)
    print(place())
    time.sleep(0.8)
