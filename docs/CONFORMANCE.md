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
| DOM | `dom` | 60,260 | 65,017 | 92.6% |
| HTML elements in the DOM | `html/dom` | 68,610 | 69,848 | 98.2% |
| HTML semantics and forms | `html/semantics` | 17,692 | 19,454 | 90.9% |
| HTML syntax | `html/syntax` | 7,910 | 7,980 | 99.1% |
| HTML web application APIs | `html/webappapis` | 2,644 | 2,998 | 88.1% |
| Navigation and windows | `html/browsers` | 2,486 | 2,711 | 91.7% |
| Canvas 2D | `html/canvas` | 4,224 | 5,808 | 72.7% |
| Web workers | `workers` | 1,109 | 1,198 | 92.5% |
| Web messaging | `webmessaging` | 236 | 246 | 95.9% |
| WebSocket | `websockets` | 1,214 | 1,464 | 82.9% |
| Fetch | `fetch/api` | 2,487 | 2,509 | 99.1% |
| XMLHttpRequest | `xhr` | 1,522 | 1,567 | 97.1% |
| URL API | `url` | 10,765 | 10,774 | 99.9% |
| Web Storage | `webstorage` | 1,281 | 1,311 | 97.7% |
| File API | `FileAPI` | 912 | 1,001 | 91.1% |
| Streams | `streams` | 1,531 | 1,536 | 99.6% |
| Web Animations | `web-animations` | 3,805 | 4,207 | 90.4% |
| CSS animations | `css/css-animations` | 1,081 | 1,221 | 88.5% |
| CSS transitions | `css/css-transitions` | 3,172 | 3,318 | 95.5% |
| CSS easing | `css/css-easing` | 142 | 167 | 85.0% |
| SVG | `svg` | 14,654 | 15,960 | 91.8% |
| Custom elements | `custom-elements` | 4,795 | 4,929 | 97.2% |
| Shadow DOM | `shadow-dom` | 8,932 | 8,998 | 99.2% |
| UI events | `uievents` | 333 | 450 | 74.0% |
| Pointer events | `pointerevents` | 1,123 | 1,522 | 73.7% |
| MathML | `mathml` | 1,850 | 4,618 | 40.0% |
| DOM parsing and XML | `domparsing` | 3,715 | 3,773 | 98.4% |
| Web Cryptography | `WebCryptoAPI` | 35,506 | 35,507 | 99.9% |
| Encoding | `encoding` | 1,105,499 | 1,105,721 | 99.9% |
| Compression | `compression` | 338 | 338 | 100% |
| CSS color | `css/css-color` | 12,566 | 12,802 | 98.1% |
| CSS grid | `css/css-grid` | 13,832 | 15,461 | 89.4% |
| CSS flexbox | `css/css-flexbox` | 4,548 | 4,818 | 94.3% |
| CSS sizing | `css/css-sizing` | 5,723 | 6,463 | 88.5% |
| CSS values | `css/css-values` | 9,271 | 9,783 | 94.7% |
| CSS transforms | `css/css-transforms` | 4,716 | 5,423 | 86.9% |
| CSS backgrounds | `css/css-backgrounds` | 3,034 | 3,434 | 88.3% |
| CSS images | `css/css-images` | 3,376 | 3,558 | 94.8% |
| CSS masking | `css/css-masking` | 4,487 | 6,615 | 67.8% |
| CSS filters | `css/filter-effects` | 3,029 | 3,349 | 90.4% |
| CSS cascade | `css/css-cascade` | 1,718 | 1,768 | 97.1% |
| CSS overflow | `css/css-overflow` | 1,131 | 1,191 | 94.9% |
| CSS conditional rules | `css/css-conditional` | 2,917 | 3,066 | 95.1% |
| CSS selectors | `css/selectors` | 6,135 | 6,219 | 98.6% |
| CSSOM | `css/cssom` | 4,160 | 4,440 | 93.6% |
| CSSOM View | `css/cssom-view` | 2,212 | 2,475 | 89.3% |
| CSS pseudo-elements | `css/css-pseudo` | 609 | 853 | 71.3% |
| CSS custom properties | `css/css-variables` | 549 | 594 | 92.4% |
| CSS font loading | `css/css-font-loading` | 181 | 242 | 74.7% |
| CSS properties and values | `css/css-properties-values-api` | 1,170 | 1,347 | 86.8% |
| IndexedDB | `IndexedDB` | 1,628 | 1,645 | 98.9% |
| Media source extensions | `media-source` | 474 | 663 | 71.4% |
| CSS containment | `css/css-contain` | 460 | 525 | 87.6% |
| Accessible names | `accname` | 482 | 483 | 99.7% |
| Accessibility of HTML | `html-aam` | 761 | 776 | 98.0% |
| Service workers | `service-workers` | 1,453 | 1,599 | 90.8% |
| Content security policy | `content-security-policy` | 3,401 | 4,152 | 81.9% |
| Mixed content | `mixed-content` | 2,180 | 2,272 | 95.9% |
| Referrer policy | `referrer-policy` | 8,376 | 8,456 | 99.0% |
| WebRTC | `webrtc` | 2,063 | 2,125 | 97.0% |
| WebCodecs | `webcodecs` | 2,266 | 2,467 | 91.8% |
| WebTransport | `webtransport` | 355 | 382 | 92.9% |
| Web Audio | `webaudio` | 5,592 | 5,798 | 96.4% |
| Media capture | `mediacapture-streams` | 464 | 496 | 93.5% |
| Encrypted media | `encrypted-media` | 250 | 292 | 85.6% |
| Cookies | `cookies` | 1,016 | 1,061 | 95.7% |
| Cookie store | `cookiestore` | 313 | 326 | 96.0% |
| Private files | `fs` | 265 | 278 | 95.3% |
| Editing | `editing` | 95,080 | 107,699 | 88.2% |
| Selection | `selection` | 23,752 | 35,824 | 66.3% |
| Notifications | `notifications` | 128 | 144 | 88.8% |
| Permissions | `permissions` | 103 | 109 | 94.4% |
| Payment request | `payment-request` | 198 | 220 | 90.0% |
| Trusted types | `trusted-types` | 2,704 | 2,744 | 98.5% |
| Import maps | `import-maps` | 364 | 396 | 91.9% |
| Resource timing | `resource-timing` | 882 | 1,017 | 86.7% |
| Intersection observer | `intersection-observer` | 402 | 445 | 90.3% |
| Resize observer | `resize-observer` | 128 | 135 | 94.8% |
| CSS text | `css/css-text` | 4,377 | 5,784 | 75.6% |
| CSS fonts | `css/css-fonts` | 8,636 | 8,712 | 99.1% |
| CSS multi-column layout | `css/css-multicol` | 1,476 | 1,622 | 90.9% |
| CSS fragmentation | `css/css-break` | 672 | 720 | 93.3% |
| CSS tables | `css/css-tables` | 584 | 674 | 86.6% |
| CSS user interface | `css/css-ui` | 2,249 | 2,390 | 94.1% |
| CSS writing modes | `css/css-writing-modes` | 351 | 425 | 82.5% |
| CSS alignment | `css/css-align` | 5,374 | 5,479 | 98.0% |
| CSS positioning | `css/css-position` | 1,553 | 1,612 | 96.3% |
| CSS anchor positioning | `css/css-anchor-position` | 13,560 | 13,646 | 99.3% |
| CSS view transitions | `css/css-view-transitions` | 1,351 | 1,449 | 93.2% |
| CSS shapes | `css/css-shapes` | 5,960 | 7,532 | 79.1% |
| CSS borders | `css/css-borders` | 4,098 | 4,595 | 89.1% |
| CSS lists | `css/css-lists` | 691 | 974 | 70.9% |
| CSS nesting | `css/css-nesting` | 132 | 134 | 98.5% |
| CSS mixins and functions | `css/css-mixins` | 441 | 554 | 79.6% |
| CSS scroll snapping | `css/css-scroll-snap` | 729 | 777 | 93.8% |
| CSS typed objects | `css/css-typed-om` | 11,282 | 12,351 | 91.3% |
| CSS motion paths | `css/motion` | 3,712 | 4,974 | 74.6% |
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
