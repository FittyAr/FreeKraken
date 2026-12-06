"""Convierte las capturas PNG (1600 × 1000) en las diapositivas WebP de la galería y sus miniaturas."""
import sys
from pathlib import Path
from PIL import Image

ORDER = ["graph", "staging", "split", "rebase", "conflicts", "menu",
         "palette", "history", "blame", "terminal", "light", "spanish"]

src, dst = Path(sys.argv[1]), Path(sys.argv[2]) / "screens"
dst.mkdir(parents=True, exist_ok=True)
for n, name in enumerate(ORDER, 1):
    img = Image.open(src / f"{name}.png").convert("RGB")
    stem = f"{n:02d}-{name}"
    img.save(dst / f"{stem}.webp", "WEBP", quality=86, method=6)
    img.resize((320, 200), Image.LANCZOS).save(dst / f"{stem}-thumb.webp", "WEBP", quality=80, method=6)
    print(stem)
