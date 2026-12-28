"""Runs web-platform-tests in headless Rustium and counts their subtests.

    python tools/wpt/run.py --wpt ../wpt dom/nodes html/syntax

See docs/TESTING.md for the setup.
"""
import argparse
import collections
import concurrent.futures
import json
import os
import pathlib
import re
import subprocess
import sys
import time

import limits

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent
EXE = ROOT / "target/release" / ("rustium.exe" if sys.platform == "win32" else "rustium")

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("paths", nargs="+", help="directories or files of the suite, relative to its root")
parser.add_argument("--wpt", required=True, type=pathlib.Path, help="the clone of web-platform-tests")
parser.add_argument("--exe", default=EXE, type=pathlib.Path, help="the browser to test")
parser.add_argument("--http", default="http://web-platform.test:8000", help="origin of the server")
parser.add_argument("--https", default="https://web-platform.test:8443", help="origin of its https variant")
parser.add_argument("--ca", type=pathlib.Path, help="certificate authority of the https server (PEM)")
parser.add_argument("--workers", action="store_true", help="only run the variants for workers")
parser.add_argument("--timeout", type=int, default=12000, help="milliseconds for each page")
parser.add_argument("--json", type=pathlib.Path, help="write all results to this file")
parser.add_argument("-j", "--jobs", type=int, default=6, help="pages at once")
parser.add_argument("--tentative", action="store_true", help="also run tests that are not settled yet")
parser.add_argument("-v", "--verbose", action="store_true", help="list pages and failures")
args = parser.parse_args()


def meta(text, key):
    return re.findall(rf"^//\s*META:\s*{key}=(.*?)\s*$", text, re.M)


def files():
    for path in args.paths:
        if (args.wpt / path).is_file():
            yield path
        for folder, _, names in os.walk(args.wpt / path):
            for name in sorted(names):
                yield (pathlib.Path(folder) / name).relative_to(args.wpt).as_posix()


def pages():
    """The addresses of the tests: one file can stand for several."""
    for file in files():
        name = file.rsplit("/", 1)[-1]
        if re.search(r"/(support|resources|tools|reference)/", "/" + file):
            continue
        if ("tentative" in name or "/tentative/" in file) and not args.tentative:
            continue
        if re.search(r"(-manual|-ref|-notref)\b", name) or ".h2." in name:
            continue
        if not name.endswith((".js", ".html", ".htm", ".xhtml", ".xht", ".svg", ".xml")):
            continue
        text = (args.wpt / file).read_text(encoding="utf-8", errors="replace")
        if name.endswith((".any.js", ".window.js")):
            scopes = re.split(r"[,\s]+", ",".join(meta(text, "global")) or "window,dedicatedworker")
            any_scope = name.endswith(".any.js")
            if args.workers:
                if not any_scope or not {"worker", "dedicatedworker"} & set(scopes):
                    continue
                file = file[:-3] + ".worker.html"
            elif any_scope and "window" not in scopes:
                continue
            else:
                file = file[:-3] + ".html"
            variants = meta(text, "variant")
        elif name.endswith(".worker.js"):
            file, variants = file[:-3] + ".html", meta(text, "variant")
        elif name.endswith(".js") or args.workers or "testharness.js" not in text:
            continue
        else:
            variants = re.findall(r"""<meta\s+name=["']?variant["']?\s+content=["']?([^"'>]*)""", text)
        for variant in variants or [""]:
            yield f"/{file}{variant}"


def time_for(page):
    """The milliseconds a page gets: more for those that say they are long."""
    path = args.wpt / re.split(r"[?#]", page)[0].lstrip("/")
    for file in (path, path.with_suffix(".js")):
        if file.exists():
            text = file.read_text(encoding="utf-8", errors="replace")
            return args.timeout * (3 if re.search(r"""name=["']?timeout["']? content=["']?long|META: *timeout=long""", text) else 1)
    return args.timeout


def run(page):
    """Returns the page, what the harness reported, and why there is no report."""
    origin = args.https if ".https." in page else args.http
    timeout = time_for(page)
    command = [args.exe, "--headless", "--enable-logging", "--window-size=800,600",
               f"--timeout={timeout}", "--input-from-console", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream", "--until-console=WPT:", "--host-resolver-rules=MAP nonexistent.* ^NOTFOUND, MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1, MAP *not-localhost 127.0.0.1", origin + page]
    try:
        done = subprocess.run(command, capture_output=True, timeout=timeout / 1000 + 28)
    except subprocess.TimeoutExpired:
        return page, None, "HANG"
    log = done.stderr.decode("utf-8", "replace")
    if report := re.search(r"^\[log\] WPT:(.*)$", log, re.M):
        return page, json.loads(report[1]), ""
    if crash := re.search(r"panicked at.*\n.*|overflowed its stack|memory allocation.*", log):
        return page, None, "CRASH " + crash[0].replace("\n", " ")
    errors = re.findall(r"^\[error\] (.*)$", log, re.M)
    return page, None, "NORESULT " + (errors[0][:200] if errors else "")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    job = limits.limit()  # noqa: F841 (must stay referenced)
    if args.ca:
        os.environ["SSL_CERT_FILE"] = str(args.ca.resolve())
    start, results = time.time(), []
    groups = collections.defaultdict(collections.Counter)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for page, report, problem in pool.map(run, dict.fromkeys(pages())):
            results.append([page, report, problem])
            count = groups["/".join(page.split("/")[1:3])]
            count["files"] += 1
            if report is None:
                count["none"] += 1
                count[problem.split(" ")[0]] += 1
                if args.verbose:
                    print(page, problem)
                continue
            failed = [t for t in report[2] if t[0] != 0]
            count["all"] += len(report[2])
            count["passed"] += len(report[2]) - len(failed)
            count["clean"] += not failed and report[0] == 0
            if args.verbose:
                print(page, f"{len(report[2]) - len(failed)}/{len(report[2])}", report[1] or "")
                for _, name, message in failed:
                    print("   ", name[:120], "|", (message or "")[:200])
    if args.json:
        args.json.write_text(json.dumps(results), encoding="utf-8")
    groups["total"] = sum(list(groups.values()), collections.Counter())
    for name, c in groups.items():
        print(f"{name:40} subtests {c['passed']}/{c['all']}  files all-pass {c['clean']}/{c['files']}  "
              f"no result {c['none']} (crash {c['CRASH']}, hang {c['HANG']})")
    print(f"{time.time() - start:.0f}s")


main()
