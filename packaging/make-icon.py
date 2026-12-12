#!/usr/bin/env python3
"""Genera packaging/signalcue.png, l'icona che il file .desktop punta.

La geometria è la stessa di crates/signalcue-gui/src/brand.rs (PULSE,
TILE_RADIUS, STROKE, DOT_RADIUS): l'app la disegna come vettori nella barra in
alto e la rasterizza per la finestra, qui serve il PNG per il pacchetto.

Uso: packaging/make-icon.py [dimensione] [file]
     packaging/make-icon.py --ico [file]     icona Windows multi-dimensione
Richiede Pillow (python3 -m pip install pillow).
"""

import sys
from pathlib import Path

from PIL import Image, ImageDraw

# --- geometria condivisa con brand.rs -------------------------------------
PULSE = [
    (0.16, 0.54),
    (0.40, 0.54),
    (0.50, 0.26),
    (0.60, 0.74),
    (0.70, 0.54),
    (0.84, 0.54),
]
TILE_RADIUS = 0.22
STROKE = 0.095
DOT_RADIUS = 0.075

TILE = (0x12, 0x14, 0x18)
BORDER = (0x2a, 0x2f, 0x38)
OSC = (0x5C, 0xE0, 0xB0)
MIDI = (0xF5, 0xA6, 0x4A)


def render(size: int) -> Image.Image:
    """L'icona a una dimensione, disegnata a 4x e ridotta."""
    # 4x supersampling: la corsa diagonale del segnale altrimenti mostra le
    # scalettature già a 64 px.
    ss = 4
    s = size * ss
    image = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)

    radius = TILE_RADIUS * s
    draw.rounded_rectangle(
        (0, 0, s - 1, s - 1), radius=radius, fill=TILE + (255,), outline=BORDER + (255,), width=ss
    )

    width = STROKE * s
    points = [(x * s, y * s) for x, y in PULSE]
    draw.line(points, fill=OSC + (255,), width=round(width), joint="curve")
    # `line` non arrotonda le estremità: un cerchio per vertice, come in brand.rs.
    for x, y in points:
        draw.ellipse(
            (x - width / 2, y - width / 2, x + width / 2, y + width / 2), fill=OSC + (255,)
        )

    dx, dy = points[-1]
    r = DOT_RADIUS * s
    draw.ellipse((dx - r, dy - r, dx + r, dy + r), fill=MIDI + (255,))

    return image.resize((size, size), Image.LANCZOS)


def write_ico(out: Path) -> int:
    """Icona .ico per Windows: ogni misura disegnata a parte.

    Passare tutte le misure evita che il piccolo (16 px, quello della barra
    delle applicazioni) sia una riduzione sfocata del grande.
    """
    sizes = [16, 24, 32, 48, 64, 128, 256]
    images = [render(size) for size in sizes]
    images[-1].save(
        out,
        format="ICO",
        sizes=[(size, size) for size in sizes],
        append_images=images[:-1],
    )
    print(f"creato: {out} ({', '.join(str(size) for size in sizes)} px)")
    return 0


def main() -> int:
    args = sys.argv[1:]
    if args and args[0] == "--ico":
        out = Path(args[1]) if len(args) > 1 else Path(__file__).with_name("signalcue.ico")
        return write_ico(out)

    size = int(args[0]) if args else 256
    out = Path(args[1]) if len(args) > 1 else Path(__file__).with_name("signalcue.png")
    render(size).save(out)
    print(f"creato: {out} ({size}x{size})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
