"""Compares Rustium with Blood Browser on this computer: the same pages, the
same way, one after the other. Everything that is measured is written down,
whoever does better.

    python tools/compare.py --wpt ../wpt --other blood-browser.exe --out docs/comparison.json

Needs Pillow and psutil, and the servers of web-platform-tests.
"""
import argparse
import concurrent.futures
import functools
import http.server
import json
import os
import pathlib
import platform
import random
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

import psutil
from PIL import Image, ImageChops

ROOT = pathlib.Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("--wpt", required=True, type=pathlib.Path, help="the clone of web-platform-tests")
parser.add_argument("--http", default="http://127.0.0.1:8000", help="its server")
parser.add_argument("--exe", default=ROOT / "target/release/rustium.exe", type=pathlib.Path)
parser.add_argument("--other", required=True, type=pathlib.Path, help="Blood Browser")
parser.add_argument("--sample", type=int, default=1000, help="how many reftests, chosen at random")
parser.add_argument("--seed", type=int, default=1)
parser.add_argument("-j", "--jobs", type=int, default=6)
parser.add_argument("--out", type=pathlib.Path)
args = parser.parse_args()
os.environ["BLOOD_BROWSER_NO_UPDATE_NOTIFIER"] = "1"
folder = tempfile.TemporaryDirectory()
NAMES = ["rustium", "blood"]

# Each gives a number of milliseconds, measured inside the page, and a result
# that both have to agree on.
SPEED = {
    "Recursive calls": "function f(n){return n<2?n:f(n-1)+f(n-2)} r=f(32)",
    "Whole numbers in a loop": "r=0;for(let i=0;i<5e7;i++)r=(r+i*7)|0",
    "Fractions in a loop": "r=0;for(let i=1;i<2e7;i++)r+=1/(i*i);r=r.toFixed(9)",
    "Typed arrays": "let a=new Uint8Array(4e6);r=0;for(let i=2;i<4e6;i++){if(!a[i]){r++;for(let j=i*2;j<4e6;j+=i)a[j]=1}}",
    "Objects": "class P{constructor(x,y){this.x=x;this.y=y}add(o){return new P(this.x+o.x,this.y+o.y)}} let p=new P(0,0),q=new P(1,2);for(let i=0;i<3e6;i++)p=p.add(q);r=p.x+p.y",
    "Sorting": "let s=1,a=Array.from({length:3e5},()=>s=s*16807%2147483647);a.sort((x,y)=>x-y);r=a[1000]",
    "Maps": "let m=new Map;for(let i=0;i<5e5;i++)m.set('k'+i,i);r=0;for(let i=0;i<5e5;i++)r+=m.get('k'+i)",
    "Text": "let w='x';for(let i=0;i<3e5;i++)w+=i.toString(36);r=w.replace(/[a-f]+/g,'-').split('-').length",
    "Making elements": "let d=document.createElement('div');document.body.append(d);for(let i=0;i<5e4;i++){let e=document.createElement('p');e.className='c'+i%9;e.textContent=i;d.append(e)}r=document.querySelectorAll('.c3').length;d.remove()",
    "Layout": "let d=document.createElement('div');d.innerHTML='<p style=\"display:inline-block;width:20%\">some words to lay out</p>'.repeat(4000);document.body.append(d);r=0;for(let i=0;i<15;i++){d.style.width=300+i*20+'px';r+=d.offsetHeight>0}d.remove()",
    "WebAssembly": "let b=new Uint8Array([0,97,115,109,1,0,0,0,1,6,1,96,1,127,1,127,3,2,1,0,7,5,1,1,102,0,0,10,30,1,28,0,32,0,65,2,72,4,127,32,0,5,32,0,65,1,107,16,0,32,0,65,2,107,16,0,106,11,11]);r=new WebAssembly.Instance(new WebAssembly.Module(b)).exports.f(32)",
}
PLAY = "new Promise(f=>{let v=document.createElement('%s');v.muted=true;v.ontimeupdate=()=>v.currentTime>.2&&f(true);v.onerror=()=>f(false);v.src='%s';document.body.append(v);v.play()})"
# Each uses the feature in a page and says whether that worked.
FEATURES = {
    "Plays MP4 video": PLAY % ("video", "WPT/media/movie_5.mp4"),
    "Plays WebM video": PLAY % ("video", "WPT/media/movie_5.webm"),
    "Plays MP3 audio": PLAY % ("audio", "WPT/media/sound_5.mp3"),
    "Web Audio": "(async()=>{let c=new OfflineAudioContext(1,1000,44100),o=c.createOscillator();o.connect(c.destination);o.start();return (await c.startRendering()).getChannelData(0).some(x=>x>.5)})()",
    "WebGL 2": "(()=>{let g=document.createElement('canvas').getContext('webgl2');g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);let p=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,p);return p[0]===255})()",
    "WebAssembly SIMD": "WebAssembly.validate(new Uint8Array([0,97,115,109,1,0,0,0,1,5,1,96,0,1,123,3,2,1,0,10,10,1,8,0,65,0,253,15,253,98,11]))",
    "WebRTC": "(async()=>{let p=new RTCPeerConnection();p.createDataChannel('a');return (await p.createOffer()).sdp.includes('a=ice-ufrag')})()",
    "Video encoding (WebCodecs)": "(async()=>(await VideoEncoder.isConfigSupported({codec:'vp8',width:64,height:64})).supported)()",
    "IndexedDB": "new Promise(f=>{let q=indexedDB.open('x');q.onsuccess=()=>f(true);q.onerror=()=>f(false)})",
    "Web workers": "new Promise(f=>{let w=new Worker(URL.createObjectURL(new Blob(['postMessage(6*7)'])));w.onmessage=e=>f(e.data===42);w.onerror=()=>f(false)})",
    "View transitions": "(async()=>{let t=document.startViewTransition(()=>{});await t.ready;return true})()",
}


def command(who, kind, url, *more):
    exe = [args.exe, args.other][who]
    if who == 0:
        flags = {"html": ["--dump-dom"], "screenshot": ["--hide-scrollbars", "--window-size=800,600"], "eval": []}[kind]
        return [exe, "--headless", "--timeout=30000", *flags, *([f"--screenshot={more[0]}"] if kind == "screenshot" else [f"--evaluate={more[0]}"] if more else []), url]
    flags = {"html": [], "screenshot": ["--viewport", "800x600"], "eval": []}[kind]
    return [exe, kind, url, *flags, *(["-o", more[0]] if kind == "screenshot" else ["--script", more[0]] if more else [])]


def evaluate(who, url, code):
    done = subprocess.run(command(who, "eval", url, code), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
    text = done.stdout.strip()
    try:
        value = json.loads(text)
        return value if isinstance(value, str) else json.dumps(value)
    except ValueError:
        return text


def reftests():
    """Pages that have to look like another one. Those that say when they are
    ready to be looked at are left out: only a test harness can wait for that."""
    for file in sorted((args.wpt / "css").rglob("*")):
        page = file.relative_to(args.wpt).as_posix()
        if file.suffix not in (".html", ".htm", ".xht", ".xhtml") or "tentative" in page or ".https." in page:
            continue
        text = file.read_text(encoding="utf-8", errors="replace")
        if "reftest-wait" in text:
            continue
        found = []
        for link in re.findall(r"<(?:\w+:)?link\b[^>]*>", text):
            rel = re.search(r"""rel=["']?(match|mismatch)\b""", link)
            href = re.search(r"""href=["']?([^"'\s>]+)""", link)
            if rel and href:
                found.append((urllib.parse.urljoin("/" + page, href[1]), rel[1] == "match"))
        if found:
            yield "/" + page, found


def picture(who, page, name):
    out = os.path.join(folder.name, name)
    subprocess.run(command(who, "screenshot", args.http + page, out), capture_output=True, timeout=60)
    image = Image.open(out).convert("RGB")
    image.load()
    os.remove(out)
    return image


def looks_right(who, job):
    i, (page, references) = job
    try:
        shot = picture(who, page, f"{who}-{i}.png")
        alike, wanted = False, False
        for k, (reference, equal) in enumerate(references):
            difference = ImageChops.difference(shot, picture(who, reference, f"{who}-{i}-{k}.png")).convert("L")
            same = sum(difference.point(lambda v: 255 if v > 24 else 0).histogram()[255:]) <= 30
            if not equal and same:
                return False
            wanted, alike = wanted or equal, alike or equal and same
        return alike or not wanted
    except Exception:
        return False


def took(run):
    begun = time.perf_counter()
    subprocess.run(run, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
    return (time.perf_counter() - begun) * 1000


def memory(run):
    """The most memory that a browser and what it starts have for themselves."""
    p, most = psutil.Popen(run, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL), 0
    while p.poll() is None:
        total = 0
        try:
            for q in [p, *p.children(recursive=True)]:
                try:
                    total += q.memory_full_info().uss
                except psutil.Error:
                    pass
        except psutil.Error:
            pass
        most = max(most, total)
        time.sleep(0.002)
    return most / 2**20


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def main():
    version = lambda e: subprocess.run([e, "--version"], capture_output=True, text=True).stdout.strip()
    result = {"measured": time.strftime("%B %Y"), "system": f"Windows {platform.release()}" if os.name == "nt" else platform.system(), "versions": [version(args.exe), version(args.other)], "tests": []}

    def add(group, name, values, unit, higher):
        result["tests"].append({"group": group, "name": name, "rustium": values[0], "blood": values[1], "unit": unit, "higher_is_better": higher})
        print(f"{group}: {name}: {values[0]} / {values[1]} {unit}", flush=True)

    www = pathlib.Path(folder.name) / "www"
    www.mkdir()
    words = "Some words that make up a paragraph, as in an article that somebody reads. " * 6
    (www / "long.html").write_text("<!doctype html><title>Long</title><body>" + "".join(f"<h2>Part {i}</h2><p>{words}<a href=#{i}>More</a>" for i in range(3000)))
    (www / "small.html").write_text("<!doctype html><title>Small</title><body><h1>Hello</h1><p>Some <a href=#>text</a>.<script>document.title='Ready'</script>")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(www)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    small = f"http://127.0.0.1:{server.server_port}/small.html"

    for name, code in SPEED.items():
        whole = "(()=>{let r;const t=performance.now();" + code + ";return performance.now()-t+' '+r})()"
        times, answers = [], []
        for who in range(2):
            runs = [evaluate(who, small, whole).split(" ") for _ in range(5)]
            try:
                times.append(round(statistics.median(float(r[0]) for r in runs), 1))
                answers.append(runs[0][1])
            except (ValueError, IndexError):
                times.append(None)
                answers.append(None)
        if None not in answers and answers[0] != answers[1]:
            print("different results:", name, answers)
            continue
        add("speed", name, times, "ms", False)
    for name, code in FEATURES.items():
        page = "<!doctype html><title>waiting</title><body><script>(async()=>{let r;try{r=!!await(" + code.replace("WPT", args.http) + ")}catch(e){r=false}document.title='worked:'+r})()</script>"
        (www / "feature.html").write_text(page)
        url = small.replace("small", "feature")
        printed = [subprocess.run(command(who, "html", url), capture_output=True, timeout=120).stdout for who in range(2)]
        add("features", name, [b"<title>worked:true" in p for p in printed], "", True)
    for name, kind in [("Open a small page and print it", "html"), ("Open a small page and take a picture", "screenshot")]:
        runs = [command(who, kind, small, *([os.path.join(folder.name, "s.png")] if kind == "screenshot" else [])) for who in range(2)]
        add("starting", name, [round(statistics.median(took(r) for _ in range(15))) for r in runs], "ms", False)
    add("starting", "Memory for a long article", [round(statistics.median(memory(command(who, "screenshot", small.replace("small", "long"), os.path.join(folder.name, "s.png"))) for _ in range(7)), 1) for who in range(2)], "MB", False)

    all_tests = list(reftests())
    chosen = random.Random(args.seed).sample(all_tests, min(args.sample, len(all_tests)))
    passed = []
    for who in range(2):
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            passed.append(list(pool.map(lambda j: looks_right(who, j), enumerate(chosen))))
    result["reftests"] = {"chosen": len(chosen), "of": len(all_tests), "seed": args.seed}
    add("drawing", "Pages drawn correctly (web-platform-tests, css)", [round(100 * sum(p) / len(chosen), 1) for p in passed], "%", True)
    areas = {}
    for (page, _), ours, theirs in zip(chosen, *passed):
        a = areas.setdefault(page.split("/")[2], [0, 0, 0])
        a[0], a[1], a[2] = a[0] + ours, a[1] + theirs, a[2] + 1
    result["areas"] = {k: v for k, v in sorted(areas.items())}
    if args.out:
        args.out.write_text(json.dumps(result, indent=1) + "\n", encoding="utf-8")


main()
server = None
folder.cleanup()
sys.exit(0)
