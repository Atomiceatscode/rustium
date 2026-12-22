# Roadmap

The goal is to do everything Chromium does. That is a very large goal, so the order matters more than the length of the list: first what most websites need, then what some need. There are no dates.

## Next

- [ ] SVG clip paths, masks, patterns, markers and filters
- [ ] IndexedDB
- [ ] Streams that follow the specification exactly, and their transfer between threads
- [ ] The missing algorithms of Web Cryptography
- [ ] Popup windows and complete session history
- [ ] Multi-column layout
- [ ] Legacy text encodings in both directions

## Then

- [ ] Container queries, `@starting-style`, filters, blend modes of elements
- [ ] 3D transforms and right-to-left text
- [ ] Colour emoji
- [ ] HTTP/2 and a disk cache
- [ ] Service workers
- [ ] A runner for reftests, so that layout is measured too
- [ ] Temporal, explicit resource management, `Intl` beyond English

## Large projects

- [ ] Separate, sandboxed processes
- [ ] Pages off the window's thread
- [ ] A faster JavaScript engine: inline caches, then a compiler to machine code
- [ ] WebAssembly
- [ ] Audio and video
- [ ] GPU rendering, WebGL and WebGPU
- [ ] Developer tools
- [ ] Accessibility tree
- [ ] Linux and macOS

## Done

- [x] HTML parsing, with every test of the shared suite passing
- [x] Block, inline, table, flexbox and grid layout
- [x] A JavaScript engine that passes 98% of the language tests of test262
- [x] Forms, frames, custom elements, shadow DOM
- [x] Canvas 2D, SVG shapes and text, web fonts
- [x] CSS animations, transitions and the Web Animations API
- [x] Fetch, XMLHttpRequest, WebSocket, CORS
- [x] Web workers, shared workers, transferable objects
