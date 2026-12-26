"""Runs the reftests of web-platform-tests: pages that have to look like another.

    python tools/wpt/reftest.py --wpt ../wpt css/css-multicol

Needs Pillow, and the servers of the suite. A few pixels may differ.
"""
import argparse
import concurrent.futures
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import urllib.parse

from PIL import Image, ImageChops

import limits

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent
EXE = ROOT / "target/release" / ("rustium.exe" if sys.platform == "win32" else "rustium")
parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("paths", nargs="+", help="directories or files of the suite, relative to its root")
parser.add_argument("--wpt", required=True, type=pathlib.Path, help="the clone of web-platform-tests")
parser.add_argument("--exe", default=EXE, type=pathlib.Path, help="the browser to test")
parser.add_argument("--http", default="http://web-platform.test:8000", help="origin of the server")
parser.add_argument("--https", default="https://web-platform.test:8443", help="its secure origin, for pages that need one")
parser.add_argument("--ca", help="the certificate that signed the one of the server")
parser.add_argument("-j", "--jobs", type=int, default=6, help="pages at once")
parser.add_argument("-v", "--verbose", action="store_true", help="list the failures")
args = parser.parse_args()
if args.ca:
    os.environ["SSL_CERT_FILE"] = args.ca
folder = tempfile.TemporaryDirectory()


def tests():
    for path in args.paths:
        top = args.wpt / path
        for file in [top] if top.is_file() else sorted(p for p in top.rglob("*") if p.is_file()):
            page = file.relative_to(args.wpt).as_posix()
            if file.suffix not in (".html", ".htm", ".xht", ".xhtml", ".svg") or "tentative" in page:
                continue
            text = file.read_text(encoding="utf-8", errors="replace")
            links = re.findall(r"<(?:\w+:)?link\b[^>]*>", text)
            found = []
            for link in links:
                rel = re.search(r"""rel=["']?(match|mismatch)\b""", link)
                href = re.search(r"""href=["']?([^"'\s>]+)""", link)
                if rel and href:
                    found.append((urllib.parse.urljoin("/" + page, href[1]), rel[1] == "match"))
            if found:
                yield "/" + page, found


def picture(page, name):
    out = os.path.join(folder.name, name)
    command = [args.exe, "--headless", "--hide-scrollbars", "--reftest", "--window-size=800,600", "--timeout=10000", "--host-resolver-rules=MAP nonexistent.* ^NOTFOUND, MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1, MAP *not-localhost 127.0.0.1",
               f"--screenshot={out}", (args.https if ".https." in page else args.http) + page]
    subprocess.run(command, capture_output=True, timeout=40)
    image = Image.open(out).convert("RGB")
    image.load()
    os.remove(out)
    return image


def run(job):
    i, (page, references) = job
    try:
        shot = picture(page, f"{i}.png")
        # Looking like one of the pages it can look like is enough.
        problems, alike = [], False
        for k, (reference, equal) in enumerate(references):
            difference = ImageChops.difference(shot, picture(reference, f"{i}-{k}.png")).convert("L")
            count = sum(difference.point(lambda v: 255 if v > 24 else 0).histogram()[255:])
            if equal and count <= 30:
                alike = True
            elif equal:
                problems.append(f"{count} pixels differ from {reference}")
            elif count <= 30:
                return page, f"looks like {reference}"
        return page, None if alike or not problems else problems[0]
    except Exception as e:
        return page, f"{type(e).__name__}: {e}"


job = limits.limit()
with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
    results = list(pool.map(run, enumerate(tests())))
for page, problem in results:
    if problem and args.verbose:
        print(page, problem)
print(f"{sum(p is None for _, p in results)}/{len(results)} reftests pass")
folder.cleanup()
