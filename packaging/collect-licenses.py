"""Collects the licences of everything inside the package into licenses/. The results are in git.

  python packaging/collect-licenses.py       Windows
  python packaging/collect-licenses.py mac   only the Rust libraries of the Mac app,
                                             into packaging/mac/licenses/

Needs the crates (cargo fetch) and, for Windows, the files of scripts/fetch-runtime.ps1.
"""
import json, pathlib, re, shutil, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
MAC = sys.argv[1:] == ["mac"]
OUT = ROOT / ("packaging/mac/licenses" if MAC else "licenses")
OUT.mkdir(exist_ok=True)

if not MAC:
    for f, name in [("microsoft.ml.onnxruntime.directml-LICENSE", "ONNX-Runtime.txt"),
                    ("microsoft.ml.onnxruntime.directml-ThirdPartyNotices.txt", "ONNX-Runtime-third-party.txt"),
                    ("microsoft.ai.directml-LICENSE.txt", "DirectML.txt")]:
        shutil.copyfile(ROOT / "runtime" / f, OUT / name)

meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform",
     "aarch64-apple-darwin" if MAC else "x86_64-pc-windows-msvc"],
    cwd=ROOT, capture_output=True, check=True).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Only what is linked into the program: no build tools and no tests.
used, todo = set(), [meta["resolve"]["root"]]
while todo:
    i = todo.pop()
    if i in used:
        continue
    used.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
used.discard(meta["resolve"]["root"])

texts, missing = {}, []
for p in sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"])):
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and re.match(r"(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)", f.name, re.I)]
    # With a choice of licences the shorter ones are enough.
    if len(files) > 1 and re.search(r"MIT", p["license"] or ""):
        files = [f for f in files if "APACHE" not in f.name.upper()] or files
    name = f'{p["name"]} {p["version"]} ({p["license"]}) {p["repository"] or ""}'.strip()
    if not files:
        missing.append(name)
    for f in files:
        text = "\n".join(line.rstrip() for line in f.read_text(encoding="utf-8", errors="replace").strip().splitlines())
        texts.setdefault(text, []).append(name)

with open(OUT / "Rust-crates.txt", "w", encoding="utf-8", newline="\n") as out:
    out.write("DepthPaper contains these open-source Rust libraries.\n")
    if missing:
        out.write("\nWithout a licence file of their own; the licence is the one they name:\n" + "".join(f"  {m}\n" for m in missing))
    for text, names in sorted(texts.items(), key=lambda t: t[1][0]):
        out.write("\n" + "=" * 80 + "\n" + "".join(f"{n}\n" for n in dict.fromkeys(names)) + "-" * 80 + "\n" + text + "\n")
print(len(used), "crates,", len(texts), "texts, without a file:", len(missing), missing)
