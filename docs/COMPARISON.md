# Rustium and Blood Browser

Written by `tools/comparison.py`. Every result of `tools/compare.py` is here, won or lost.

Measured in January 2027 on one Windows 10 PC with Rustium 0.1.0 and blood-browser 0.1.14, both without a window. Rustium is ahead in 15, Blood Browser in 5, and 6 are even (the same, or within 10%).

## Speed of scripts and layout

| | Rustium | Blood Browser |
| --- | ---: | ---: |
| Recursive calls | **70 ms** | 99 ms |
| Whole numbers in a loop | **190 ms** | 1,020 ms |
| Fractions in a loop | **32 ms** | 423 ms |
| Typed arrays | **77 ms** | 414 ms |
| Objects | **177 ms** | 471 ms |
| Sorting | 176 ms | 160 ms |
| Maps | **247 ms** | 324 ms |
| Text | **79 ms** | 103 ms |
| Making elements | 93 ms | **71 ms** |
| Layout | 450 ms | **109 ms** |
| WebAssembly | **26 ms** | 260 ms |

## Features

| | Rustium | Blood Browser |
| --- | ---: | ---: |
| Plays MP4 video | **yes** | no |
| Plays WebM video | **yes** | no |
| Plays MP3 audio | **yes** | no |
| Web Audio | **yes** | no |
| WebGL 2 | yes | yes |
| WebAssembly SIMD | yes | yes |
| WebRTC | **yes** | no |
| Video encoding (WebCodecs) | **yes** | no |
| IndexedDB | yes | yes |
| Web workers | yes | yes |
| View transitions | yes | yes |

## Starting and memory

| | Rustium | Blood Browser |
| --- | ---: | ---: |
| Open a small page and print it | 102 ms | **14 ms** |
| Open a small page and take a picture | 105 ms | **31 ms** |
| Memory for a long article | 104.6 MB | **57.7 MB** |

## Drawing

| | Rustium | Blood Browser |
| --- | ---: | ---: |
| Pages drawn correctly (web-platform-tests, css) | **81.5%** | 67.2% |

The pages are 1,000 picked at random (seed 1) from the 24,096 CSS reftests of web-platform-tests. A page is right when its picture matches that of its reference page, by the same rule for both browsers.

## What this doesn't show

- The scripts are small and each does one thing. Real pages do many at once.
- It is one PC with Windows. Blood Browser documents a faster JavaScript tier that only its Linux version has.
- The tests were chosen and written by the Rustium project.
- Both browsers change quickly, so newer versions may differ.

## Run it yourself

```sh
python tools/compare.py --help
```
