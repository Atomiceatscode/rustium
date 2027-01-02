"""Writes the comparison with Blood Browser that `compare.py` has measured.

    python tools/compare.py … --out docs/comparison.json
    python tools/comparison.py

All results go into docs/COMPARISON.md, the ones Rustium wins also into README.md.
"""

import json
import pathlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
CLOSE = 1.1  # Anything closer than this is called even.


def winner(t):
    ours, theirs = t["rustium"], t["blood"]
    if ours is None or theirs is None or ours == theirs:
        return None
    if isinstance(ours, bool):
        return "rustium" if ours else "blood"
    more = max(ours, theirs) / max(min(ours, theirs), 1e-9)
    if more < CLOSE:
        return None
    return "rustium" if (ours > theirs) == t["higher_is_better"] else "blood"


def shown(v, unit):
    if v is None:
        return "not measured"
    if isinstance(v, bool):
        return "yes" if v else "no"
    return f"{v:,.0f} {unit}" if unit == "ms" and v >= 10 else f"{v:g}{'' if unit == '%' else ' '}{unit}"


def table(tests, mark):
    lines = ["| | Rustium | Blood Browser |", "| --- | ---: | ---: |"]
    for t in tests:
        cells = [shown(t[w], t["unit"]) for w in ("rustium", "blood")]
        if mark and winner(t):
            i = ("rustium", "blood").index(winner(t))
            cells[i] = f"**{cells[i]}**"
        lines.append(f"| {t['name']} | {cells[0]} | {cells[1]} |")
    return "\n".join(lines)


def main():
    d = json.loads((ROOT / "docs/comparison.json").read_text(encoding="utf-8"))
    tests, sample = d["tests"], d["reftests"]
    names = {"speed": "Speed of scripts and layout", "features": "Features", "starting": "Starting and memory", "drawing": "Drawing"}
    count = [sum(winner(t) == w for t in tests) for w in ("rustium", "blood", None)]
    full = [
        "# Rustium and Blood Browser",
        "Written by `tools/comparison.py`. Every result of `tools/compare.py` is here, won or lost.",
        f"Measured in {d['measured']} on one {d['system']} PC with {' and '.join(d['versions'])}, both without a window. "
        f"Rustium is ahead in {count[0]}, Blood Browser in {count[1]}, and {count[2]} are even (the same, or within 10%).",
    ]
    for group, title in names.items():
        full += [f"## {title}", table([t for t in tests if t["group"] == group], True)]
    full += [
        f"The pages are {sample['chosen']:,} picked at random (seed {sample['seed']}) from the {sample['of']:,} CSS reftests of web-platform-tests. "
        "A page is right when its picture matches that of its reference page, by the same rule for both browsers.",
        "## What this doesn't show",
        "- The scripts are small and each does one thing. Real pages do many at once.\n"
        "- It is one PC with Windows. Blood Browser documents a faster JavaScript tier that only its Linux version has.\n"
        "- The tests were chosen and written by the Rustium project.\n"
        "- Both browsers change quickly, so newer versions may differ.",
        "## Run it yourself",
        "```sh\npython tools/compare.py --help\n```",
    ]
    (ROOT / "docs/COMPARISON.md").write_text("\n\n".join(full) + "\n", encoding="utf-8", newline="\n")

    wins = [t for t in tests if winner(t) == "rustium"]
    timed = [t for t in wins if not isinstance(t["rustium"], bool)]
    only = [t["name"][0].lower() + t["name"][1:] if t["name"].startswith("Plays") else t["name"] for t in wins if isinstance(t["rustium"], bool)]
    section = [
        "<!-- ahead: written by tools/comparison.py -->",
        "## Where Rustium is ahead",
        "Measured against [Blood Browser](https://github.com/context-dot-dev/blood-browser), another browser engine written from scratch. These are the tests Rustium wins:",
        table(timed, False),
        f"Only Rustium passed these: {', '.join(only)}." if only else "",
        "Blood Browser opens pages faster and uses less memory. [All results and how they were measured](docs/COMPARISON.md)",
        "<!-- /ahead -->",
    ]
    p = ROOT / "README.md"
    s = p.read_bytes().decode("utf-8")
    end = "\r\n" if "\r\n" in s else "\n"
    new = "\n\n".join(x for x in section if x).replace("\n", end)
    if "<!-- ahead" in s:
        a, b = s.index("<!-- ahead"), s.index("<!-- /ahead -->") + len("<!-- /ahead -->")
        s = s[:a] + new + s[b:]
    else:
        s = s.replace("## Architecture", new + end * 2 + "## Architecture", 1)
    p.write_bytes(s.encode("utf-8"))


main()
