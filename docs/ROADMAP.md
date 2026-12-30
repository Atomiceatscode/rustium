# Roadmap

The goal is to do everything Chromium does. That is a very large goal, so the order matters more than the length of the list: first what most websites need, then what some need. There are no dates.

## Next

- [ ] Less memory and faster layout on large pages
- [ ] Popup windows and complete session history
- [x] Multi-column layout (columns inside of columns are not divided further)

## Then

- [x] `@starting-style`, `@scope`, `revert` and `revert-layer`
- [x] Right-to-left text
- [x] SMIL animations
- [x] Colour emoji
- [x] Service workers
- [ ] Every CSS module measured with reftests
- [x] Temporal
- [ ] `Intl` beyond English

## Large projects

- [x] Pages in a sandboxed process, away from the window
- [x] A process for each site
- [ ] Frames of other sites in processes of their own
- [x] A compiler from JavaScript to machine code, for x86-64
- [ ] A second one that optimises what runs most
- [ ] A compiler to machine code for WebAssembly, and its modules in `import`
- [x] WebGPU, with 99% of the API part of its conformance suite passing
- [ ] Pages drawn on the GPU
- [x] WebRTC: calls, data channels, simulcast, encoded transforms (no TURN over TCP, no VP9 sending)
- [ ] Developer tools
- [x] Accessible roles, names and states of elements, as tests ask for them
- [ ] Handing the accessibility tree to screen readers
- [ ] Linux and macOS

## Done

- [x] HTML parsing, with every test of the shared suite passing
- [x] Block, inline, table, flexbox and grid layout
- [x] A JavaScript engine that passes 99% of the language tests of test262
- [x] Forms, frames, custom elements, shadow DOM
- [x] Canvas 2D, SVG shapes and text, web fonts
- [x] CSS animations, transitions and the Web Animations API
- [x] SVG patterns, markers, masks, clip paths and filters
- [x] CSS filters, blending, 3D transforms and container queries
- [x] Styling only what a change affects
- [x] WebAssembly, interpreted, with its JavaScript interface
- [x] Streams, compression and Web Cryptography
- [x] Every encoding of the Encoding standard
- [x] HTTP/2, HTTP/3 and a cache in memory and on the disk
- [x] WebTransport
- [x] A runner for reftests
- [x] Audio and video, with media source extensions
- [x] Video decoded on the graphics card
- [x] IndexedDB, caches, private files and cookies, kept from one start to the next
- [x] Web Audio
- [x] WebGL and WebGL 2, with a shader translator of its own
- [x] CSS font loading and `@property`
- [x] Fetch, XMLHttpRequest, WebSocket, CORS
- [x] Web workers, shared workers, transferable objects, shared memory
- [x] Mixed content, CORP, COEP, COOP and response blocking
