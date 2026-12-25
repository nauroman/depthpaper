"""Checks the lengths of the Partner Center fields in SUBMISSION.md."""
import pathlib, re, sys

text = pathlib.Path(__file__).with_name("SUBMISSION.md").read_text(encoding="utf-8")
bad = 0


def field(name):
    m = re.search(r"^\*\*" + re.escape(name) + r"\*\*[^\n]*\n(.*?)(?=\n\*\*|\n## |\Z)", text, re.S | re.M)
    return m.group(1).strip() if m else ""


def check(label, value, limit):
    global bad
    ok = 0 < len(value) <= limit
    bad += not ok
    print(f"{'ok  ' if ok else 'FAIL'} {label:28} {len(value):5}/{limit}")


for short, long, new, features, terms in (
    ("Short description", "Description", "What's new in this version", "Product features", "Search terms"),
    ("Краткое описание", "Описание", "Что нового в этой версии", "Функции продукта", "Ключевые слова"),
):
    check(short, field(short), 270)
    check(long, field(long), 10000)
    check(new, field(new), 1500)
    lines = [l[2:] for l in field(features).splitlines() if l.startswith("- ")]
    check(features, "x" * len(lines), 20)
    for l in lines:
        check("  feature", l, 200)
    words = [w.strip() for w in field(terms).split("·")]
    check(terms, "x" * len(words), 7)
    for w in words:
        check("  term", w, 30)
notes = re.search(r"## 8\..*?```\n(.*?)```", text, re.S).group(1)
check("Notes for certification", notes, 10000)
sys.exit(bool(bad))
