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
| JavaScript: built-ins | `test262 built-ins/` | 23,980 | 24,245 | 98.9% |
| JavaScript: Intl | `test262 intl402/` | 3,156 | 3,436 | 91.8% |
| DOM | `dom` | 65,057 | 65,784 | 98.8% |
| HTML elements in the DOM | `html/dom` | 69,187 | 69,848 | 99.0% |
| HTML semantics and forms | `html/semantics` | 19,386 | 20,322 | 95.3% |
| HTML syntax | `html/syntax` | 8,219 | 8,289 | 99.1% |
| HTML web application APIs | `html/webappapis` | 2,701 | 3,091 | 87.3% |
| Navigation and windows | `html/browsers` | 2,824 | 3,125 | 90.3% |
| Canvas 2D | `html/canvas` | 5,192 | 5,933 | 87.5% |
| Web workers | `workers` | 1,133 | 1,227 | 92.3% |
| Web messaging | `webmessaging` | 236 | 248 | 95.1% |
| WebSocket | `websockets` | 1,216 | 1,471 | 82.6% |
| Fetch | `fetch/api` | 2,598 | 2,647 | 98.1% |
| XMLHttpRequest | `xhr` | 1,539 | 1,587 | 96.9% |
| URL API | `url` | 10,765 | 10,774 | 99.9% |
| Web Storage | `webstorage` | 1,281 | 1,311 | 97.7% |
| File API | `FileAPI` | 912 | 1,001 | 91.1% |
| Streams | `streams` | 1,531 | 1,536 | 99.6% |
| Web Animations | `web-animations` | 4,020 | 4,258 | 94.4% |
| CSS animations | `css/css-animations` | 1,204 | 1,226 | 98.2% |
| CSS transitions | `css/css-transitions` | 2,970 | 3,335 | 89.0% |
| CSS easing | `css/css-easing` | 142 | 167 | 85.0% |
| SVG | `svg` | 15,359 | 15,967 | 96.1% |
| Custom elements | `custom-elements` | 4,852 | 4,984 | 97.3% |
| Shadow DOM | `shadow-dom` | 8,948 | 9,015 | 99.2% |
| UI events | `uievents` | 336 | 453 | 74.1% |
| Pointer events | `pointerevents` | 1,174 | 1,609 | 72.9% |
| MathML | `mathml` | 4,476 | 4,628 | 96.7% |
| DOM parsing and XML | `domparsing` | 3,708 | 3,773 | 98.2% |
| Web Cryptography | `WebCryptoAPI` | 35,506 | 35,507 | 99.9% |
| Encoding | `encoding` | 1,105,499 | 1,105,721 | 99.9% |
| Compression | `compression` | 338 | 338 | 100% |
| CSS color | `css/css-color` | 12,598 | 12,802 | 98.4% |
| CSS grid | `css/css-grid` | 14,140 | 15,461 | 91.4% |
| CSS flexbox | `css/css-flexbox` | 4,578 | 4,818 | 95.0% |
| CSS sizing | `css/css-sizing` | 6,091 | 6,479 | 94.0% |
| CSS values | `css/css-values` | 9,572 | 9,783 | 97.8% |
| CSS transforms | `css/css-transforms` | 5,210 | 5,424 | 96.0% |
| CSS backgrounds | `css/css-backgrounds` | 3,244 | 3,434 | 94.4% |
| CSS images | `css/css-images` | 3,523 | 3,558 | 99.0% |
| CSS masking | `css/css-masking` | 4,736 | 6,615 | 71.5% |
| CSS filters | `css/filter-effects` | 3,293 | 3,349 | 98.3% |
| CSS cascade | `css/css-cascade` | 1,722 | 1,767 | 97.4% |
| CSS overflow | `css/css-overflow` | 1,133 | 1,194 | 94.8% |
| CSS conditional rules | `css/css-conditional` | 3,174 | 3,317 | 95.6% |
| CSS selectors | `css/selectors` | 6,136 | 6,221 | 98.6% |
| CSSOM | `css/cssom` | 4,321 | 4,441 | 97.2% |
| CSSOM View | `css/cssom-view` | 2,341 | 2,613 | 89.5% |
| CSS pseudo-elements | `css/css-pseudo` | 760 | 853 | 89.0% |
| CSS custom properties | `css/css-variables` | 556 | 594 | 93.6% |
| CSS font loading | `css/css-font-loading` | 181 | 242 | 74.7% |
| CSS properties and values | `css/css-properties-values-api` | 1,172 | 1,348 | 86.9% |
| IndexedDB | `IndexedDB` | 1,634 | 1,647 | 99.2% |
| Media source extensions | `media-source` | 474 | 663 | 71.4% |
| CSS containment | `css/css-contain` | 469 | 528 | 88.8% |
| Accessible names | `accname` | 482 | 483 | 99.7% |
| Accessibility of HTML | `html-aam` | 761 | 776 | 98.0% |
| Service workers | `service-workers` | 1,396 | 1,531 | 91.1% |
| Content security policy | `content-security-policy` | 3,530 | 4,332 | 81.4% |
| Mixed content | `mixed-content` | 2,180 | 2,272 | 95.9% |
| Referrer policy | `referrer-policy` | 8,376 | 8,456 | 99.0% |
| WebRTC | `webrtc` | 2,063 | 2,125 | 97.0% |
| WebCodecs | `webcodecs` | 2,266 | 2,467 | 91.8% |
| WebTransport | `webtransport` | 355 | 382 | 92.9% |
| Web Audio | `webaudio` | 5,593 | 5,811 | 96.2% |
| Media capture | `mediacapture-streams` | 464 | 496 | 93.5% |
| Encrypted media | `encrypted-media` | 250 | 292 | 85.6% |
| Cookies | `cookies` | 1,174 | 1,216 | 96.5% |
| Cookie store | `cookiestore` | 313 | 326 | 96.0% |
| Private files | `fs` | 265 | 278 | 95.3% |
| Editing | `editing` | 95,127 | 107,699 | 88.3% |
| Selection | `selection` | 34,027 | 34,089 | 99.8% |
| Notifications | `notifications` | 128 | 144 | 88.8% |
| Permissions | `permissions` | 103 | 109 | 94.4% |
| Payment request | `payment-request` | 198 | 220 | 90.0% |
| Trusted types | `trusted-types` | 2,709 | 2,760 | 98.1% |
| Import maps | `import-maps` | 364 | 396 | 91.9% |
| Resource timing | `resource-timing` | 893 | 1,034 | 86.3% |
| Intersection observer | `intersection-observer` | 402 | 445 | 90.3% |
| Resize observer | `resize-observer` | 128 | 135 | 94.8% |
| CSS text | `css/css-text` | 5,095 | 5,784 | 88.0% |
| CSS fonts | `css/css-fonts` | 8,589 | 8,712 | 98.5% |
| CSS multi-column layout | `css/css-multicol` | 1,585 | 1,621 | 97.7% |
| CSS fragmentation | `css/css-break` | 672 | 720 | 93.3% |
| CSS tables | `css/css-tables` | 587 | 674 | 87.0% |
| CSS user interface | `css/css-ui` | 2,333 | 2,390 | 97.6% |
| CSS writing modes | `css/css-writing-modes` | 351 | 425 | 82.5% |
| CSS alignment | `css/css-align` | 5,374 | 5,479 | 98.0% |
| CSS positioning | `css/css-position` | 1,560 | 1,612 | 96.7% |
| CSS anchor positioning | `css/css-anchor-position` | 13,576 | 13,646 | 99.4% |
| CSS view transitions | `css/css-view-transitions` | 1,421 | 1,453 | 97.7% |
| CSS shapes | `css/css-shapes` | 7,520 | 7,532 | 99.8% |
| CSS borders | `css/css-borders` | 4,296 | 4,595 | 93.4% |
| CSS lists | `css/css-lists` | 688 | 974 | 70.6% |
| CSS nesting | `css/css-nesting` | 132 | 134 | 98.5% |
| CSS mixins and functions | `css/css-mixins` | 441 | 554 | 79.6% |
| CSS scroll snapping | `css/css-scroll-snap` | 753 | 800 | 94.1% |
| CSS typed objects | `css/css-typed-om` | 11,659 | 12,351 | 94.3% |
| CSS motion paths | `css/motion` | 4,972 | 4,974 | 99.9% |
| Media queries | `css/mediaqueries` | 1,668 | 1,700 | 98.1% |
| Video captions | `webvtt` | 194 | 251 | 77.2% |
<!-- table: end -->

`vendored` suites are in this repository and run with `cargo test`. The rest are directories of [web-platform-tests](https://github.com/web-platform-tests/wpt) and [test262](https://github.com/tc39/test262).

## How to read them

- One test file holds many checks, called subtests. The table counts subtests.
- Files that end without any result (a crash, a hang or a script error) have no known number of subtests, so they are **not** in the totals.
- Left out of web-platform-tests: manual tests, tests marked tentative, and tests that need HTTP/2 on the server.
- test262 is counted by file, and nothing is left out: proposals the engine does not attempt yet count as failures, and so do languages other than English in `Intl`.
- The rows were measured on the same day, most of them with the same build; built-ins, accname and html-aam with one a few hours newer. Some areas may have improved since.
- Tests that compare pictures (reftests) are not in these numbers.

## Measuring again

[TESTING.md](TESTING.md) explains how to run the suites. Put new numbers in [`conformance.json`](conformance.json), then run

```sh
python tools/conformance.py
```

to redraw the chart and the table.
