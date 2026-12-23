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
| JavaScript: language | `test262 language/` | 24,752 | 24,858 | 99.5% |
| JavaScript: built-ins | `test262 built-ins/` | 19,224 | 24,245 | 79.2% |
| DOM | `dom` | 60,362 | 65,639 | 91.9% |
| HTML elements in the DOM | `html/dom` | 62,833 | 67,994 | 92.4% |
| HTML semantics and forms | `html/semantics` | 10,249 | 15,414 | 66.4% |
| HTML syntax | `html/syntax` | 7,970 | 8,871 | 89.8% |
| HTML web application APIs | `html/webappapis` | 2,153 | 2,845 | 75.6% |
| Navigation and windows | `html/browsers` | 886 | 2,397 | 36.9% |
| Canvas 2D | `html/canvas` | 3,873 | 5,904 | 65.5% |
| Web workers | `workers` | 1,056 | 1,178 | 89.6% |
| Web messaging | `webmessaging` | 219 | 248 | 88.3% |
| WebSocket | `websockets` | 1,211 | 1,456 | 83.1% |
| Fetch | `fetch/api` | 2,227 | 2,629 | 84.7% |
| XMLHttpRequest | `xhr` | 1,174 | 1,507 | 77.9% |
| URL API | `url` | 10,534 | 10,773 | 97.7% |
| Web Storage | `webstorage` | 1,224 | 1,267 | 96.6% |
| File API | `FileAPI` | 775 | 953 | 81.3% |
| Streams | `streams` | 1,518 | 1,532 | 99.0% |
| Web Animations | `web-animations` | 3,557 | 4,251 | 83.6% |
| CSS animations | `css/css-animations` | 893 | 1,226 | 72.8% |
| CSS transitions | `css/css-transitions` | 2,989 | 3,328 | 89.8% |
| CSS easing | `css/css-easing` | 99 | 167 | 59.2% |
| SVG | `svg` | 14,026 | 15,933 | 88.0% |
| Custom elements | `custom-elements` | 3,003 | 4,838 | 62.0% |
| Shadow DOM | `shadow-dom` | 2,288 | 8,870 | 25.7% |
| UI events | `uievents` | 238 | 269 | 88.4% |
| Pointer events | `pointerevents` | 525 | 594 | 88.3% |
| MathML | `mathml` | 1,154 | 4,585 | 25.1% |
| DOM parsing and XML | `domparsing` | 504 | 2,716 | 18.5% |
| Web Cryptography | `WebCryptoAPI` | 35,495 | 35,499 | 99.9% |
| Encoding | `encoding` | 1,091,597 | 1,091,736 | 99.9% |
| Compression | `compression` | 320 | 338 | 94.6% |
| CSS color | `css/css-color` | 5,895 | 12,802 | 46.0% |
| CSS grid | `css/css-grid` | 5,872 | 15,461 | 37.9% |
| CSS flexbox | `css/css-flexbox` | 2,544 | 4,818 | 52.8% |
| CSS sizing | `css/css-sizing` | 4,602 | 6,479 | 71.0% |
| CSS values | `css/css-values` | 3,325 | 9,783 | 33.9% |
| CSS transforms | `css/css-transforms` | 4,442 | 5,421 | 81.9% |
| CSS backgrounds | `css/css-backgrounds` | 2,685 | 3,434 | 78.1% |
| CSS images | `css/css-images` | 2,307 | 3,560 | 64.8% |
| CSS masking | `css/css-masking` | 3,978 | 6,615 | 60.1% |
| CSS filters | `css/filter-effects` | 2,661 | 3,349 | 79.4% |
| CSS cascade | `css/css-cascade` | 813 | 1,749 | 46.4% |
| CSS overflow | `css/css-overflow` | 542 | 1,061 | 51.0% |
| CSS conditional rules | `css/css-conditional` | 2,733 | 3,065 | 89.1% |
| CSS selectors | `css/selectors` | 4,813 | 6,046 | 79.6% |
| CSSOM | `css/cssom` | 2,664 | 4,442 | 59.9% |
| CSSOM View | `css/cssom-view` | 1,406 | 2,662 | 52.8% |
| CSS pseudo-elements | `css/css-pseudo` | 286 | 808 | 35.3% |
| CSS custom properties | `css/css-variables` | 390 | 594 | 65.6% |
| CSS font loading | `css/css-font-loading` | 117 | 190 | 61.5% |
| CSS properties and values | `css/css-properties-values-api` | 603 | 1,034 | 58.3% |
| IndexedDB | `IndexedDB` | 1,577 | 1,599 | 98.6% |
| Media source extensions | `media-source` | 346 | 578 | 59.8% |
| CSS containment | `css/css-contain` | 337 | 527 | 63.9% |
<!-- table: end -->

`vendored` suites are in this repository and run with `cargo test`. The rest are directories of [web-platform-tests](https://github.com/web-platform-tests/wpt) and [test262](https://github.com/tc39/test262).

## How to read them

- One test file holds many checks, called subtests. The table counts subtests.
- Files that end without any result (a crash, a hang or a script error) have no known number of subtests, so they are **not** in the totals.
- Left out of web-platform-tests: manual tests, tests marked tentative, and tests that need simulated input or HTTP/2.
- test262 is counted by file, and nothing is left out: proposals the engine does not attempt yet, such as Temporal, count as failures.
- Rows were measured with different builds. Some areas may have improved since.
- Tests that compare pictures (reftests) are run by a newer version of the runner, and each counts as one check. Rows measured before it, such as DOM and HTML semantics, don't have them.
- CSS modules that are not listed, such as multi-column layout and writing modes, have not been measured in full. Most of them would score low.

## Measuring again

[TESTING.md](TESTING.md) explains how to run the suites. Put new numbers in [`conformance.json`](conformance.json), then run

```sh
python tools/conformance.py
```

to redraw the chart and the table.
