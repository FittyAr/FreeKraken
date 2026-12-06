"""Genera assets/social.png (1200 × 630): icono, nombre, lema y una captura del grafo."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter, ImageFont

site, shot = Path(sys.argv[1]), Path(sys.argv[2])
W, H = 1200, 630
img = Image.new("RGB", (W, H), (8, 12, 13))
glow = Image.new("RGB", (W, H), (0, 0, 0))
ImageDraw.Draw(glow).ellipse((620, 60, 1300, 640), fill=(31, 111, 120))
img = Image.blend(img, glow.filter(ImageFilter.GaussianBlur(120)), 0.55)

# Captura recortada a la derecha, con borde redondeado.
cap = Image.open(shot).convert("RGB").crop((300, 0, 1600, 1000)).resize((780, 600), Image.LANCZOS)
mask = Image.new("L", cap.size, 0)
ImageDraw.Draw(mask).rounded_rectangle((0, 0, *cap.size), 18, fill=255)
img.paste(cap, (560, 70), mask)

icon = Image.open(site / "assets/icon.png").convert("RGBA").resize((112, 112), Image.LANCZOS)
img.paste(icon, (64, 92), icon)
d = ImageDraw.Draw(img)
font = lambda w, s: ImageFont.truetype(f"/usr/share/fonts/noto/NotoSans-{w}.ttf", s)
d.text((64, 236), "FreeKraken", font=font("Bold", 64), fill=(241, 245, 244))
lines = ["Cliente Git libre y gratuito", "Free & open-source Git client"]
d.text((64, 326), lines[0], font=font("Medium", 30), fill=(60, 191, 176))
d.text((64, 368), lines[1], font=font("Regular", 26), fill=(145, 163, 162))
d.text((64, 520), "Linux · Windows · macOS", font=font("Regular", 24), fill=(244, 241, 222))
d.text((64, 556), "freekraken.fitty.ar", font=font("Regular", 22), fill=(145, 163, 162))
img.save(site / "assets/social.png", optimize=True)
