"""Keeps the numbers on the project's pages up to date.

It draws the chart of docs/conformance.json, writes its table to
docs/CONFORMANCE.md, and counts the lines of each crate for README.md. Run it
from the root of the repository after changing the numbers or the code:

    python tools/conformance.py
"""
import json
import pathlib
import re
from html import escape

ROOT = pathlib.Path(__file__).resolve().parent.parent
DATA = json.loads((ROOT / "docs/conformance.json").read_text(encoding="utf-8"))
START, END = "<!-- table: begin -->", "<!-- table: end -->"
THEMES = {
    # text, secondary text, lines, bars
    "light": ("#1f2328", "#59636e", "#d1d9e0", "#d9480f"),
    "dark": ("#f0f6fc", "#9198a1", "#3d444d", "#f0692b"),
}
FONT = "system-ui, -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif"


def rate(s):
    return 100 * s["passed"] / s["total"]


def shown(p):
    """Rounds down, so that only a perfect score reads as 100%."""
    return "100%" if p == 100 else f"{int(p * 10) / 10:.1f}%"


def chart(theme):
    ink, dim, line, bar = THEMES[theme]
    rows = sorted((s for s in DATA["suites"] if s.get("chart")), key=lambda s: -rate(s))
    left, width, step, top = 232, 500, 26, 62
    bottom = top + step * len(rows)
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 {bottom + 34}" width="800" height="{bottom + 34}" '
        f'font-family="{FONT}" role="img" aria-label="Share of conformance tests passed, by area">',
        f'<text x="0" y="18" font-size="16" font-weight="600" fill="{ink}">Conformance tests passed</text>',
        f'<text x="0" y="38" font-size="12.5" fill="{dim}">Share of checks passed, by area. {DATA["measured"]}</text>',
    ]
    for tick in (0, 25, 50, 75, 100):
        x = left + width * tick / 100 + 0.5
        out.append(f'<path d="M{x} {top - 4}V{bottom}" stroke="{line}"/>')
        out.append(f'<text x="{x}" y="{bottom + 18}" font-size="11.5" text-anchor="middle" fill="{dim}">{tick}%</text>')
    for i, s in enumerate(rows):
        y, w = top + i * step + 4, max(width * rate(s) / 100, 4)
        middle = y + 11
        out.append(f'<text x="{left - 12}" y="{middle}" font-size="13" text-anchor="end" fill="{ink}">{escape(s["area"])}</text>')
        out.append(f'<path d="M{left} {y}h{w - 4:.1f}a4 4 0 0 1 4 4v6a4 4 0 0 1-4 4h-{w - 4:.1f}z" fill="{bar}"/>')
        out.append(f'<text x="{left + w + 8:.1f}" y="{middle}" font-size="12.5" fill="{ink}">{shown(rate(s))}</text>')
    return "\n".join(out + ["</svg>", ""])


def table():
    rows = ["| Area | Suite | Passed | Total | Rate |", "| --- | --- | ---: | ---: | ---: |"]
    for s in DATA["suites"]:
        counts = f'{s["passed"]:,} | {s["total"]:,}' if "total" in s else "— | —"
        rows.append(f'| {s["area"]} | `{s["source"]}` | {counts} | {shown(rate(s))} |')
    return "\n".join(rows)


for theme in THEMES:
    (ROOT / f"docs/assets/conformance-{theme}.svg").write_text(chart(theme), encoding="utf-8", newline="\n")
page = ROOT / "docs/CONFORMANCE.md"
before, rest = page.read_text(encoding="utf-8").split(START)
after = rest.split(END)[1]
page.write_text(f"{before}{START}\n{table()}\n{END}{after}", encoding="utf-8", newline="\n")


def lines(crate):
    """Lines of Rust and of JavaScript in a crate, without build output."""
    files = [f for kind in ("*.rs", "*.js") for f in crate.rglob(kind)]
    return sum(f.read_bytes().count(b"\n") for f in files)


def readme(text):
    """Puts the current numbers into the text of README.md."""
    counts = {c.name: lines(c) for c in (ROOT / "crates").iterdir() if c.is_dir()}
    total = f"about {round(sum(counts.values()), -3):,} lines"
    text = re.sub(r"about [\d,]+ lines", total, text)
    row = re.compile(r"^\| \[`(\w+)`\]\(crates/\w+\) \| [\d,]+ \| (.*) \|$", re.M)
    rows = {m[1]: m[2] for m in row.finditer(text)}
    if missing := counts.keys() - rows.keys():
        raise SystemExit(f"README.md does not say what these crates do: {', '.join(sorted(missing))}")
    order = iter(sorted(counts, key=lambda c: -counts[c]))
    text = row.sub(lambda _: (lambda c: f"| [`{c}`](crates/{c}) | {round(counts[c], -2):,} | {rows[c]} |")(next(order)), text)
    rates = {s["source"]: shown(rate(s)) for s in DATA["suites"]}
    for alt, badge, source in (("test262 language tests", "test262_language", "test262 language/"), ("DOM tests", "WPT_dom", "dom")):
        text = re.sub(rf'alt="{alt}: [^"]*"', f'alt="{alt}: {rates[source]}"', text)
        text = re.sub(rf"badge/{badge}-[\d.]+%25", f"badge/{badge}-{rates[source]}25", text)
    worst = min((s for s in DATA["suites"] if s.get("chart")), key=rate)
    return re.sub(r"parsing to [\d.]+% for [^.]+\.", f"parsing to {shown(rate(worst))} for {worst['area']}.", text)


if __name__ == "__main__":
    front = ROOT / "README.md"
    front.write_text(readme(front.read_text(encoding="utf-8")), encoding="utf-8", newline="\n")
