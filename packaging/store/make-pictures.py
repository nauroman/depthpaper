"""Draws the pictures of the Microsoft Store page: poster, box art and the screenshots in both languages.

  python packaging/store/make-pictures.py [part of a name]

They are HTML pages pictured by headless Chrome or Edge. What the program shows in them is real:
source/view-*.webp come from "depthpaper-engine snapshot", source/question-*.png and
source/menu-*.png are the program's own windows, docs/images/step-*.webp are the steps of a scene.
"""
import pathlib, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
BROWSERS = [
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
]
SRC = (HERE / "source").as_uri()
STEPS = (ROOT / "docs/images").as_uri()
ICON = (ROOT / "assets/DepthPaper.svg").as_uri()

STYLE = """
*{box-sizing:border-box;margin:0}
body{font-family:"Segoe UI Variable Display","Segoe UI",sans-serif;-webkit-font-smoothing:antialiased;overflow:hidden}
img{display:block}
.shot{width:1920px;height:1080px;padding:76px 100px;color:#fff;background:linear-gradient(135deg,#35b3a1,#0b7a6d 52%,#07443d);display:flex;flex-direction:column;align-items:center}
h1{font-size:66px;font-weight:600;letter-spacing:-.02em;line-height:1.1;text-align:center}
.screen{position:relative;background:#101918;border-radius:22px;padding:12px;box-shadow:0 40px 80px -30px rgba(0,20,17,.7)}
.screen>.in{position:relative;border-radius:12px;overflow:hidden}
.bar{position:absolute;inset:auto 0 0;display:flex;align-items:center;justify-content:flex-end;background:rgba(16,26,24,.72);color:#fff}
.menu{border-radius:9px;box-shadow:0 14px 40px rgba(0,0,0,.45)}
"""


def head(x):
    """Screen and viewer from above, as on the website."""
    return f"""<svg width="300" height="116" viewBox="0 0 150 58"><path d="M31 5L{x} 46L119 5" fill="#fff" fill-opacity=".16"/>
<path d="M31 4H119" stroke="#fff" stroke-width="5" stroke-linecap="round"/><circle cx="{x}" cy="47" r="9" fill="#ffd9b0"/></svg>"""


def look(title):
    one = lambda side, x: f"""<div style="display:grid;justify-items:center;gap:38px"><div class="screen"><div class="in">
<img src="{SRC}/view-{side}.webp" width="826" height="465"></div></div>{head(x)}</div>"""
    return f"""<div class="shot"><h1>{title}</h1><div style="display:flex;gap:34px;margin-top:96px">{one('left', 38)}{one('right', 112)}</div></div>"""


def menu(title, lang):
    return f"""<div class="shot" style="padding-bottom:0"><h1>{title}</h1><div class="screen" style="margin-top:58px"><div class="in">
<img src="{SRC}/view-centre.webp" width="1420" height="799">
<img class="menu" src="{SRC}/menu-{lang}.png" style="position:absolute;right:52px;bottom:66px;height:605px">
<div class="bar" style="height:52px;padding:0 26px;gap:22px;font-size:20px"><img src="{ICON}" width="28" height="28"><span>9:41</span></div>
</div></div></div>"""


def question(title, lang):
    return f"""<div class="shot" style="position:relative;overflow:hidden;background:#0b7a6d"><img src="{SRC}/view-right.webp" style="position:absolute;inset:-30px;width:1980px;filter:blur(9px) brightness(.62)">
<h1 style="position:relative">{title}</h1><img src="{SRC}/question-{lang}.png" style="position:relative;margin:auto;width:{1130 if lang == 'en' else 1030}px;border-radius:14px;box-shadow:0 40px 90px rgba(0,20,17,.6)"></div>"""


def steps(title, captions):
    cells = "".join(f"""<div><div class="screen" style="padding:9px;border-radius:18px"><div class="in"><img src="{STEPS}/step-{n}.webp" width="536" height="302"></div></div>
<p style="font-size:34px;line-height:1.3;margin-top:34px;padding:0 6px;text-wrap:balance">{c}</p></div>""" for n, c in zip(("photo", "depth", "behind"), captions))
    return f"""<div class="shot"><h1>{title}</h1><div style="display:grid;grid-template-columns:repeat(3,554px);gap:28px;margin:auto 0">{cells}</div></div>"""


def poster(w, h, icon, name, line):
    return f"""<div style="width:{w}px;height:{h}px;background:#f7f4ed;display:flex;flex-direction:column;align-items:center;padding-top:{round(h*.182)}px;color:#12312c">
<img src="{ICON}" width="{icon}" height="{icon}"><b style="font-size:{name}px;font-weight:700;letter-spacing:-.03em;line-height:1;margin-top:{round(h*.062)}px">DepthPaper</b>
<span style="font-size:{line}px;font-weight:500;color:#4c6660;margin-top:{round(h*.027)}px">Look into your wallpaper</span></div>"""


PICTURES = {
    "images/PosterArt-1440x2160.png": (1440, 2160, poster(1440, 2160, 820, 200, 84)),
    "images/BoxArt-1080x1080.png": (1080, 1080, f'<img src="{ICON}" width="996" height="996" style="margin:42px">'),
    "screenshots/en-1-look-around.png": (1920, 1080, look("Move your head and look around things")),
    "screenshots/en-2-near-the-clock.png": (1920, 1080, menu("On your desktop, behind the icons", "en")),
    "screenshots/en-3-camera-or-mouse.png": (1920, 1080, question("The camera or the mouse: you choose", "en")),
    "screenshots/en-4-your-photo.png": (1920, 1080, steps("Works with the wallpaper you already have", (
        "Your photo", "How far away everything is", "What was hidden behind the things in front"))),
    "screenshots/ru-1-look-around.png": (1920, 1080, look("Двигайте головой и заглядывайте за предметы")),
    "screenshots/ru-2-near-the-clock.png": (1920, 1080, menu("На рабочем столе, позади значков", "ru")),
    "screenshots/ru-3-camera-or-mouse.png": (1920, 1080, question("Камера или мышь: выбираете вы", "ru")),
    "screenshots/ru-4-your-photo.png": (1920, 1080, steps("Работает с вашими обоями", (
        "Ваша фотография", "Насколько далеко каждый предмет", "Что было скрыто за предметами"))),
}


def draw(item):
    name, (w, h, body) = item
    browser = next(b for b in BROWSERS if pathlib.Path(b).exists())
    out = HERE / name
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        page = pathlib.Path(tmp, "page.html")
        page.write_text(f"<!doctype html><meta charset=utf-8><style>{STYLE}</style>{body}", encoding="utf-8")
        subprocess.run([browser, "--headless=new", "--hide-scrollbars", "--allow-file-access-from-files", "--default-background-color=00000000",
                        f"--user-data-dir={tmp}/profile", f"--window-size={w},{h}", "--force-device-scale-factor=1",
                        "--virtual-time-budget=4000", f"--screenshot={out}", page.as_uri()], check=True, capture_output=True, timeout=90)
    return f"{name}  {out.stat().st_size // 1024} KB"


with ThreadPoolExecutor(4) as pool:
    for line in pool.map(draw, [i for i in PICTURES.items() if "".join(sys.argv[1:2]) in i[0]]):
        print(line)
