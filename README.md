<div align="center">

<img src="docs/assets/logo.svg" width="120" alt="">

# Rustium

**A web browser and browser engine written from scratch in Rust.**

Its own HTML parser, CSS engine, layout, painter and JavaScript engine.<br>
No Chromium, no WebKit, no Gecko, no V8.

<img alt="Status: experimental" src="https://img.shields.io/badge/status-experimental-5f9e3f">
<img alt="Written in Rust" src="https://img.shields.io/badge/rust-stable-2b7350?logo=rust">
<img alt="Platform: Windows" src="https://img.shields.io/badge/platform-windows-2b7350">
<a href="docs/CONFORMANCE.md"><img alt="test262 language tests: 99.6%" src="https://img.shields.io/badge/test262_language-99.6%25-5f9e3f"></a>
<a href="docs/CONFORMANCE.md"><img alt="DOM tests: 99.2%" src="https://img.shields.io/badge/WPT_dom-99.2%25-5f9e3f"></a>
<a href="LICENSE"><img alt="Licence: BSD-3-Clause" src="https://img.shields.io/badge/licence-BSD--3--Clause-2b7350"></a>

[Quick start](#quick-start) ·
[What works](#what-works) ·
[Conformance](#conformance) ·
[Architecture](#architecture) ·
[Roadmap](docs/ROADMAP.md) ·
[Contributing](CONTRIBUTING.md)

<br>

<img src="docs/assets/demo.png" width="860" alt="A demo page drawn by Rustium: a Mandelbrot set made by four web workers, with text and animated CSS around it">

<sub>Rustium showing <a href="examples/demo.html"><code>examples/demo.html</code></a>: web workers, canvas, CSS grid, SVG and animations.</sub>

</div>

## About

Rustium is a browser engine in Rust that aims to do what Chromium does, working only from the public web standards. Everything between the bytes from the network and the pixels on the screen is written in this repository: about 264,000 lines so far.

It is a young project. It opens and runs many real websites, and it is measured against the same public test suites as every other browser. It is not a finished browser.

> [!WARNING]
> Each site runs in a sandboxed process of its own, but nobody has audited Rustium. Don't use it for banking, passwords or anything private.

<div align="center">
<img src="docs/assets/wikipedia.png" width="860" alt="The Wikipedia article on web browsers, open in Rustium">
</div>

## Quick start

You need Windows 10 or later, a current stable [Rust toolchain](https://rustup.rs), and the C++ build tools of Visual Studio.

```sh
git clone https://github.com/Atomiceatscode/rustium.git
cd rustium
cargo run --release -- https://en.wikipedia.org
```

The first build takes a few minutes. The browser is then at `target/release/rustium.exe`.

### Without a window

The headless flags follow those of Chromium:

```sh
rustium --headless --screenshot=page.png --window-size=1280,720 https://example.com
rustium --headless --dump-dom https://example.com
rustium --headless --evaluate="document.title" https://example.com
```

`rustium --help` lists all of them.

<details>
<summary>Keyboard shortcuts of the window</summary>

| Keys | Action |
| --- | --- |
| <kbd>Ctrl</kbd>+<kbd>T</kbd>, <kbd>Ctrl</kbd>+<kbd>W</kbd> | Open or close a tab |
| <kbd>Ctrl</kbd>+<kbd>Tab</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> | Next or previous tab |
| <kbd>Ctrl</kbd>+<kbd>L</kbd> | Go to the address bar |
| <kbd>Ctrl</kbd>+<kbd>R</kbd>, <kbd>F5</kbd> | Reload |
| <kbd>Alt</kbd>+<kbd>←</kbd>, <kbd>Alt</kbd>+<kbd>→</kbd> | Back or forward |
| <kbd>Ctrl</kbd>+<kbd>+</kbd>, <kbd>Ctrl</kbd>+<kbd>-</kbd>, <kbd>Ctrl</kbd>+<kbd>0</kbd> | Zoom |

</details>

### Only the JavaScript engine

```sh
cargo run --release -p rustium-js -- -e "[1, 2, 3].map(x => x ** 2).join()"
```

## What works

| Area | State |
| --- | --- |
| **HTML** | Parser that passes the shared suite, forms, frames, custom elements, shadow DOM, templates |
| **CSS** | Cascade layers, nesting, custom properties, media and container queries, `:has()`, animations and transitions |
| **Layout** | Block, inline, floats, positioning, tables, flexbox, grid |
| **Painting** | Anti-aliased software renderer: gradients, shadows, rounded corners, 2D and 3D transforms, filters, blending, masks, clip paths, SVG and its animations |
| **JavaScript** | Classes, modules, async, generators, proxies, BigInt, typed arrays, `using`, on a bytecode interpreter with a compiler to x86-64 machine code |
| **Web APIs** | DOM, fetch, XHR, WebSocket, canvas 2D, WebGL, WebGL 2 and WebGPU, WebRTC, WebCodecs, Web Audio, web, shared and service workers, messaging, blobs, storage that outlasts the browser, IndexedDB, observers, streams, compression, `crypto.subtle`, WebAssembly |
| **Audio and video** | MP4, WebM, Ogg, MP3, AAC, FLAC and WAV files, media source extensions as streaming sites use them, captions, controls; decoded by Media Foundation, most video on the graphics card |
| **Text** | Shaping, ligatures, both directions of writing, font fallback across scripts, WOFF and WOFF2, every legacy encoding |
| **Network** | HTTP/1.1, HTTP/2 and HTTP/3, WebTransport, TLS 1.2 and 1.3, brotli, gzip and Zstandard, a cache in memory and on the disk, cookies, CORS, mixed content, CORP and COEP checks |
| **Browser** | Tabs, history, zoom, an address bar that also searches, a dark interface, headless mode |

### What doesn't work yet

- Drawing pages on the graphics card, though WebGL and WebGPU use it
- Protected video that needs Widevine or PlayReady; only Clear Key works
- `Intl` in languages other than English
- Extensions, developer tools, find in page
- Browsing history and open tabs last until the program ends
- Frames of other sites share the process of the page that they are in
- Only Windows has been tried

The [roadmap](docs/ROADMAP.md) says what comes next.

## Conformance

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/conformance-dark.svg">
  <img alt="Bar chart of the share of conformance tests passed in each area. From 100% for URL and HTML parsing to 82.6% for WebSocket." src="docs/assets/conformance-light.svg">
</picture>

The numbers come from [web-platform-tests](https://github.com/web-platform-tests/wpt), [test262](https://github.com/tc39/test262) and [html5lib-tests](https://github.com/html5lib/html5lib-tests). [All results](docs/CONFORMANCE.md) lists every area and explains what is counted and what is left out. Only some areas include picture comparison tests so far.

<!-- ahead: written by tools/comparison.py -->

## Where Rustium is ahead

Measured against [Blood Browser](https://github.com/context-dot-dev/blood-browser), another browser engine written from scratch. These are the tests Rustium wins:

| | Rustium | Blood Browser |
| --- | ---: | ---: |
| Recursive calls | 75 ms | 97 ms |
| Whole numbers in a loop | 192 ms | 1,052 ms |
| Fractions in a loop | 37 ms | 436 ms |
| Typed arrays | 77 ms | 418 ms |
| Objects | 182 ms | 484 ms |
| Maps | 256 ms | 344 ms |
| Text | 78 ms | 103 ms |
| WebAssembly | 26 ms | 262 ms |
| Pages drawn correctly (web-platform-tests, css) | 81.5% | 67.2% |

Only Rustium passed these: plays MP4 video, plays WebM video, plays MP3 audio, Web Audio, WebRTC, Video encoding (WebCodecs).

Blood Browser opens pages faster and uses less memory. [All results and how they were measured](docs/COMPARISON.md)

<!-- /ahead -->

## Architecture

```mermaid
flowchart LR
    url --> net
    net --> html
    html --> dom
    dom --> css
    css --> layout
    layout --> paint
    paint --> browser
    js <--> engine
    engine --- dom
    engine --> browser

    classDef part fill:#d9480f,stroke:#7c2d12,color:#fff
    class url,net,html,dom,css,layout,paint,js,engine,browser part
```

| Crate | Lines | What it does |
| --- | ---: | --- |
| [`engine`](crates/engine) | 93,600 | Pages: loading, scripts, Web APIs, events, forms, animations, workers |
| [`js`](crates/js) | 55,400 | Lexer, parser, bytecode, interpreter, machine code compiler, garbage collector, standard library, WebAssembly |
| [`css`](crates/css) | 30,800 | Parsing, selectors, the cascade, computed values, interpolation, typed objects |
| [`layout`](crates/layout) | 21,700 | Boxes, formatting contexts, line breaking, fonts |
| [`paint`](crates/paint) | 14,000 | Rasterizer, compositing, canvas 2D, SVG |
| [`media`](crates/media) | 10,600 | Containers, codecs, cameras, microphones and other devices |
| [`net`](crates/net) | 10,000 | HTTP/1.1 to HTTP/3, TLS, cookies, caches, WebSocket, WebTransport |
| [`html`](crates/html) | 6,700 | Tokenizer, tree construction, XML |
| [`gl`](crates/gl) | 4,900 | WebGL: the shader translator and its state |
| [`rtc`](crates/rtc) | 4,100 | WebRTC: ICE, DTLS, SCTP, RTP and congestion control |
| [`browser`](crates/browser) | 3,700 | The window, tabs, headless mode |
| [`audio`](crates/audio) | 2,300 | The nodes of Web Audio |
| [`dom`](crates/dom) | 2,300 | The node tree |
| [`gpu`](crates/gpu) | 1,700 | WebGPU, on top of wgpu |
| [`gate`](crates/gate) | 1,300 | Messages between the browser and its sandboxed page processes |
| [`url`](crates/url) | 1,100 | The URL standard |

[ARCHITECTURE.md](docs/ARCHITECTURE.md) follows a page from its address to the screen.

## Clean room

The engine is written from the specifications of the WHATWG, W3C, IETF and Ecma. The source code of Chromium, V8, WebKit and Gecko is not consulted. Where a specification leaves a choice open, Chrome is observed from outside, like any user could. [CLEAN_ROOM.md](docs/CLEAN_ROOM.md) has the rules, their limits, and the list of libraries used.

## Contributing

Bug reports about real websites are the most useful thing you can send. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build, test and propose changes. Report security problems [privately](SECURITY.md).

## Licence

[BSD 3-Clause](LICENSE). The test data in [`third_party`](third_party) keeps its own licences.

Rustium is an independent project. It is not affiliated with or endorsed by Google, the Chromium project or the Rust Foundation. Names of other products belong to their owners.
