"""Draws the Mac icon, assets/DepthPaper.icns, from assets/DepthPaper.svg. The result is in git.

  python packaging/mac/make-icon.py [preview.png]

Needs Pillow and Chrome or Edge, which draws the SVG. The menu bar icon,
assets/DepthPaperMenuTemplate.svg, is drawn apart and used as it is.
"""
import io, math, pathlib, re, struct, subprocess, sys, tempfile
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[2]
BROWSERS = [
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
]
BIG = 1024
# Apple's icon grid: the shape takes 824 of 1024 pixels and casts a shadow.
INSET, SIDE, K = 100, 824, 824 / 466


def squircle(n=5):
    """macOS's icon shape, near enough. macOS 26 and later clip every icon to it, and the keycap's
    own corners would lose their edge at the bottom; so the keycap takes that shape itself."""
    points = []
    for i in range(720):
        c, s = math.cos(i * math.pi / 360), math.sin(i * math.pi / 360)
        x, y = (math.copysign(abs(v) ** (2 / n), v) * SIDE / 2 + BIG / 2 for v in (c, s))
        points.append(f"{x:.2f} {y:.2f}")
    return "M" + "L".join(points) + "Z"


svg = (ROOT / "assets/DepthPaper.svg").read_text(encoding="utf-8")
face = re.search(r'id="depthpaper-face" fill="(#\w{6})"', svg)[1]
edge = re.search(r'id="depthpaper-edge" fill="(#\w{6})"', svg)[1]
picture = re.search(r'<g id="depthpaper-picture">.*?</g>', svg, re.S)[0]
# The face is the shape raised by the height of the edge, which shows below it.
page = f"""<style>*{{margin:0}}svg{{display:block}}</style>
<svg xmlns="http://www.w3.org/2000/svg" width="{BIG}" height="{BIG}" viewBox="0 0 {BIG} {BIG}">
<defs><clipPath id="s"><path d="{squircle()}"/></clipPath>
<filter id="d" x="-20%" y="-20%" width="140%" height="140%"><feDropShadow dx="0" dy="10" stdDeviation="10" flood-opacity=".3"/></filter></defs>
<path d="{squircle()}" fill="{edge}" filter="url(#d)"/>
<g clip-path="url(#s)"><path d="{squircle()}" fill="{face}" transform="translate(0 {-32 * K:.2f})"/>
<rect x="{INSET}" y="{INSET}" width="{SIDE}" height="{SIDE / 2}" fill="{face}"/></g>
<g transform="translate({INSET} {INSET}) scale({K:.5f})">{picture}</g></svg>"""

browser = next(b for b in BROWSERS if pathlib.Path(b).exists())
with tempfile.TemporaryDirectory() as tmp:
    html, out = pathlib.Path(tmp, "icon.html"), pathlib.Path(tmp, "icon.png")
    html.write_text(page, encoding="utf-8")
    subprocess.run([browser, "--headless", "--hide-scrollbars", "--default-background-color=00000000",
                    f"--user-data-dir={tmp}/profile", f"--window-size={BIG},{BIG}", f"--screenshot={out}", html.as_uri()],
                   check=True, capture_output=True, timeout=60)
    big = Image.open(out).convert("RGBA").copy()
assert big.size == (BIG, BIG) and big.getpixel((2, 2))[3] == 0

# An .icns file holds PNG pictures under four-letter names.
parts = b""
for kind, size in (("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256), ("ic08", 256), ("ic14", 512),
                   ("ic09", 512), ("ic10", 1024)):
    png = io.BytesIO()
    big.resize((size, size), Image.LANCZOS).save(png, "PNG", optimize=True)
    parts += kind.encode() + struct.pack(">I", len(png.getvalue()) + 8) + png.getvalue()
(ROOT / "assets/DepthPaper.icns").write_bytes(b"icns" + struct.pack(">I", len(parts) + 8) + parts)
if len(sys.argv) > 1:
    big.save(sys.argv[1])
