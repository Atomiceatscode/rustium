# Conformance

Browsers share public test suites, so progress can be counted instead of claimed. These are the current numbers, good and bad.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/conformance-dark.svg">
  <img alt="Bar chart of the share of conformance tests passed in each area" src="assets/conformance-light.svg">
</picture>

## Results

<!-- table: begin -->
| Area | Suite | Passed | Total | Rate |
| --- | --- | ---: | ---: | ---: |
| URL parsing (urltestdata) | `vendored` | 987 | 987 | 100% |
| HTML tokenizer (html5lib) | `vendored` | 7,042 | 7,042 | 100% |
| HTML tree construction | `vendored` | 3,898 | 3,898 | 100% |
| JavaScript: language | `test262 language/` | 24,376 | 24,835 | 98.1% |
| JavaScript: built-ins | `test262 built-ins/` | 18,490 | 24,245 | 76.2% |
| DOM | `dom` | 60,358 | 65,638 | 91.9% |
| HTML elements in the DOM | `html/dom` | 62,833 | 67,994 | 92.4% |
| HTML semantics and forms | `html/semantics` | 10,249 | 15,414 | 66.4% |
| HTML syntax | `html/syntax` | 3,470 | 5,192 | 66.8% |
| HTML web application APIs | `html/webappapis` | 2,153 | 2,845 | 75.6% |
| Navigation and windows | `html/browsers` | 886 | 2,397 | 36.9% |
| Canvas 2D | `html/canvas` | 2,697 | 4,175 | 64.5% |
| Web workers | `workers` | 1,053 | 1,178 | 89.3% |
| Web messaging | `webmessaging` | 219 | 248 | 88.3% |
| WebSocket | `websockets` | 1,211 | 1,456 | 83.1% |
| Fetch | `fetch/api` | 1,415 | 1,808 | 78.2% |
| XMLHttpRequest | `xhr` | 704 | 1,220 | 57.7% |
| URL API | `url` | 10,534 | 10,773 | 97.7% |
| Web Storage | `webstorage` | 1,224 | 1,267 | 96.6% |
| File API | `FileAPI` | 477 | 637 | 74.8% |
| Streams | `streams` | 650 | 993 | 65.4% |
| Web Animations | `web-animations` | 3,488 | 4,251 | 82.0% |
| CSS animations | `css/css-animations` | 875 | 1,225 | 71.4% |
| CSS transitions | `css/css-transitions` | 2,940 | 3,328 | 88.3% |
| CSS easing | `css/css-easing` | 99 | 167 | 59.2% |
| SVG | `svg` | 8,694 | 15,933 | 54.5% |
| Custom elements | `custom-elements` | 2,666 | 4,142 | 64.3% |
| Shadow DOM | `shadow-dom` | 2,106 | 8,686 | 24.2% |
| UI events | `uievents` | 238 | 269 | 88.4% |
| Pointer events | `pointerevents` | 525 | 594 | 88.3% |
| MathML | `mathml` | 1,154 | 4,585 | 25.1% |
| DOM parsing and XML | `domparsing` | 265 | 1,997 | 13.2% |
| Web Cryptography | `WebCryptoAPI` | 4,057 | 34,908 | 11.6% |
| Encoding | `encoding` | 12,138 | 229,043 | 5.2% |
<!-- table: end -->

`vendored` suites are in this repository and run with `cargo test`. The rest are directories of [web-platform-tests](https://github.com/web-platform-tests/wpt) and [test262](https://github.com/tc39/test262).

## How to read them

- One test file holds many checks, called subtests. The table counts subtests.
- Files that end without any result (a crash, a hang or a script error) have no known number of subtests, so they are **not** in the totals. The largest group is `html/syntax`, with 117 such files out of 276.
- Left out of web-platform-tests: tests that compare pictures (reftests), manual tests, tests marked tentative, and tests that need simulated input or HTTP/2.
- test262 is counted by file, and nothing is left out: proposals the engine does not attempt yet, such as Temporal and explicit resource management, count as failures.
- Rows were measured with different builds. Some areas may have improved since.
- **CSS layout has no number here.** Most of its tests are reftests, which the runner does not support yet.
- Encoding and Web Cryptography are low because whole families are missing: most legacy text encoders and most algorithms.

## Measuring again

[TESTING.md](TESTING.md) explains how to run the suites. Put new numbers in [`conformance.json`](conformance.json), then run

```sh
python tools/conformance.py
```

to redraw the chart and the table.
