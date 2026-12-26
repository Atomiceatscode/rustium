# Clean-room policy

Rustium reimplements what browsers do from public descriptions of what they do.

## Rules

1. **Work from the standards.** WHATWG, W3C, IETF, Ecma and Khronos publish what a browser has to do. Name the section in a comment where it helps.
2. **Don't consult the source code of other browser engines**: Chromium, Blink, V8, Skia, WebKit, JavaScriptCore, Gecko, SpiderMonkey, Servo, Ladybird. Not to copy, and not to look up how they solved something.
3. **Observe from outside.** Where a standard is silent, use an installed browser as a black box: load a page, look at the picture, read the values that scripts can see.
4. **Shared test suites are fine.** web-platform-tests, test262 and html5lib-tests exist for every implementation.
5. If you have worked on another engine's code recently, please leave the same area here to someone else.

## Limits

These are the project's working rules. They are not a legal opinion, and no separate teams wrote a specification and an implementation, as in the strict sense of a clean room. Much of the code was written with the help of an AI model, whose training data may have included public source code of other browsers. No such code was opened or copied while working on this repository.

## Libraries

Third-party crates are used for plumbing that is not the point of the project:

| Purpose | Crates |
| --- | --- |
| TLS and cryptography | `rustls`, `aws-lc-rs`, `webpki-roots` |
| Compression | `flate2`, `brotli` |
| Image decoding | `image`, `jxl-oxide` |
| Audio and video codecs that Windows lacks | `openh264`, `rav1d`, `rav1e`, `opus-pure`, `vp8-encoder` |
| Packets of WebRTC | `dimpl`, `sctp-proto` |
| Packets of QUIC | `quinn-proto`, `quinn-udp`, `socket2`, `bytes` |
| Graphics card, shader translation of WebGPU | `wgpu-core`, `naga` |
| Fonts and shaping | `fontdb`, `rustybuzz`, which brings `ttf-parser` |
| Text tables | `idna`, `encoding_rs`, `unicode-linebreak`, `unicode-ident`, `unicode-normalization`, `unicode-segmentation`, `regex-syntax` (character tables only) |
| Time zones | `chrono`, `chrono-tz`, `iana-time-zone` |
| Memory allocation | `mimalloc` |
| Window and clipboard | `winit`, `softbuffer`, `arboard` |

Parsing, styling, layout, painting and JavaScript use no libraries beyond these.

## Test data

[`third_party`](../third_party) contains data from html5lib-tests, web-platform-tests and the HTML Standard's list of character references, under their own licences.
