"""Draws every icon of DepthPaper from assets/DepthPaper.svg. The results are in git.

  python packaging/make-icons.py

Needs Pillow and Chrome or Edge, which draws the SVG once in a large size.
"""
import io, pathlib, struct, subprocess, tempfile
from PIL import Image, ImageDraw

ROOT = pathlib.Path(__file__).resolve().parent.parent
SVG = ROOT / "assets/DepthPaper.svg"
BROWSERS = [
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
]
BIG = 2048


def draw_big():
    browser = next(b for b in BROWSERS if pathlib.Path(b).exists())
    with tempfile.TemporaryDirectory() as tmp:
        page, out = pathlib.Path(tmp, "icon.html"), pathlib.Path(tmp, "icon.png")
        page.write_text(f"<style>*{{margin:0}}svg{{display:block;width:{BIG}px;height:{BIG}px}}</style>{SVG.read_text()}")
        subprocess.run([browser, "--headless", "--hide-scrollbars", "--default-background-color=00000000",
                        f"--user-data-dir={tmp}/profile", f"--window-size={BIG},{BIG}", f"--screenshot={out}", page.as_uri()],
                       check=True, capture_output=True, timeout=60)
        return Image.open(out).convert("RGBA").copy()


big = draw_big()
assert big.size == (BIG, BIG) and big.getpixel((2, 2))[3] == 0


def tile(w, h, icon):
    """The keycap centred on a transparent canvas."""
    im = Image.new("RGBA", (w, h))
    im.alpha_composite(big.resize((icon, icon), Image.LANCZOS), ((w - icon) // 2, (h - icon) // 2))
    return im


def save(im, path):
    path.parent.mkdir(parents=True, exist_ok=True)
    im.save(path, optimize=True)


# The logos of the package; build-store.ps1 indexes their sizes.
A = ROOT / "packaging/Assets"
for s in (100, 125, 150, 200, 400):
    px = lambda v: round(v * s / 100)
    save(tile(px(44), px(44), px(44)), A / f"Square44x44Logo.scale-{s}.png")
    save(tile(px(150), px(150), px(104)), A / f"Square150x150Logo.scale-{s}.png")
    save(tile(px(310), px(150), px(104)), A / f"Wide310x150Logo.scale-{s}.png")
    save(tile(px(50), px(50), px(50)), A / f"StoreLogo.scale-{s}.png")
for t in (16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256):
    for form in ("", "_altform-unplated", "_altform-lightunplated"):
        save(tile(t, t, t), A / f"Square44x44Logo.targetsize-{t}{form}.png")

# The program's icon. In the notification area it has one pixel of margin per 32, at least one,
# as ArrowKeys, Ambitype and HotkeyAI have, so that all of them are equally big there.
entries, data = b"", b""
sizes = (16, 20, 24, 32, 40, 48, 64, 256)
for t in sizes:
    png = io.BytesIO()
    tile(t, t, t - 2 * max(1, (t + 16) // 32)).save(png, "PNG")
    entries += struct.pack("<BBBBHHII", t % 256, t % 256, 0, 0, 1, 32, len(png.getvalue()), 6 + 16 * len(sizes) + len(data))
    data += png.getvalue()
(ROOT / "assets/DepthPaper.ico").write_bytes(struct.pack("<HHH", 0, 1, len(sizes)) + entries + data)

# The website and the Store page.
save(tile(512, 512, 512), ROOT / "docs/icon.png")
(ROOT / "docs/icon.svg").write_bytes(SVG.read_bytes())


def poster(w, h, icon):
    im = Image.new("RGB", (w, h))
    d = ImageDraw.Draw(im)
    for y in range(h):
        k = y / (h - 1)
        d.line([(0, y), (w, y)], fill=tuple(round(a + (b - a) * k) for a, b in zip((232, 246, 243), (190, 224, 218))))
    im.paste(big.resize((icon, icon), Image.LANCZOS), ((w - icon) // 2, (h - icon) // 2), big.resize((icon, icon), Image.LANCZOS))
    return im


store = ROOT / "packaging/store/images"
save(tile(300, 300, 300), store / "StoreLogo-300x300.png")
save(poster(1080, 1080, 620), store / "BoxArt-1080x1080.png")
save(poster(1440, 2160, 820), store / "PosterArt-1440x2160.png")
print("done")
