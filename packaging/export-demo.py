"""Turns a finished scene of DepthPaper into the pictures of the live demo on the website.

  depthpaper-engine build PHOTO --size 3840x2160
  python packaging/export-demo.py cache/<name>.scene [WIDTH]

Writes docs/demo/front.webp (the photo), back.webp (what is behind the things in it) and
depth.webp (red: nearness of the front, green: nearness of the back, blue: halo mask).
"""
import json, pathlib, sys
import numpy as np
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "docs/demo"
OUT.mkdir(parents=True, exist_ok=True)

raw = pathlib.Path(sys.argv[1]).read_bytes()
width = int(sys.argv[2]) if len(sys.argv) > 2 else 1600
assert raw[:8] == b"3DFRAME1"
w, h, mx, my = np.frombuffer(raw, "<u4", 4, 8)
n = int(w) * int(h)
front = np.frombuffer(raw, np.uint8, n * 4, 24).reshape(h, w, 4)
back = np.frombuffer(raw, np.uint8, n * 4, 24 + n * 4).reshape(h, w, 4)
near_f = np.frombuffer(raw, "<f2", n, 24 + n * 8).reshape(h, w).astype(np.float32)
near_b = np.frombuffer(raw, "<f2", n, 24 + n * 10).reshape(h, w).astype(np.float32)

k = width / float(w - 2 * mx)
size = (round(float(w) * k), round(float(h) * k))
img = lambda a: Image.fromarray(a)
img(front[..., :3].copy()).resize(size, Image.LANCZOS).save(OUT / "front.webp", quality=88, method=6)
img(back[..., :3].copy()).resize(size, Image.LANCZOS).save(OUT / "back.webp", quality=72, method=6)
# Depth keeps hard edges: averaging a tree with the sky behind it would give a wall between them.
plane = lambda a: np.asarray(img((np.clip(a, 0, 1) * 255 + 0.5).astype(np.uint8)).resize(size, Image.NEAREST))
halo = np.asarray(img(front[..., 3].copy()).resize(size, Image.BOX))
img(np.dstack([plane(near_f), plane(near_b), halo])).save(OUT / "depth.webp", lossless=True, method=6)
print(json.dumps({"canvas": size, "margin": [round(float(mx) * k, 2), round(float(my) * k, 2)]}))
for f in sorted(OUT.glob("*.webp")):
    print(f.name, f.stat().st_size // 1024, "KB")
