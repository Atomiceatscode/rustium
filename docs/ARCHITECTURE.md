# Architecture

Rustium is one Cargo workspace. Each crate covers one part of the platform and knows nothing about the crates that use it, so most of them can be read and tested alone.

## From an address to the screen

```mermaid
sequenceDiagram
    participant B as browser
    participant E as engine
    participant N as net
    participant H as html
    participant J as js
    participant L as css and layout
    participant P as paint
    B->>E: open a URL
    E->>N: request, on a fetch thread
    N-->>E: response
    loop until the document ends
        E->>H: parse
        H-->>E: nodes, or a script to run
        E->>J: run the script
        J-->>E: changes to the document
    end
    E->>L: styles, boxes, positions
    L-->>E: tree of fragments
    B->>P: paint the fragments
    P-->>B: pixels
```

1. **`url`** parses the address with the state machine of the URL Standard. Function names match the specification, so the code can be checked against it line by line.
2. **`net`** fetches it. The client is blocking and shared by a pool of fetch threads, which also decode images. Cross-origin checks are made in `engine`, which knows who is asking.
3. **`html`** turns bytes into tokens and tokens into a tree. The parser stops at every script that has to run first, and scripts can write into its input.
4. **`dom`** holds the tree in an arena. A node is a number (`NodeId`) that stays valid after the node is removed.
5. **`css`** parses style sheets, matches selectors, sorts the cascade and computes styles. Inherited values are shared between elements until one of them changes.
6. **`layout`** builds boxes from styled elements and places them. The result is a tree of fragments, each positioned relative to its parent.
7. **`paint`** walks the fragments in the painting order of CSS 2, Appendix E, and draws them with a software rasterizer. The same walk answers what lies under the mouse.
8. **`engine`** ties it together. A page is a `Core` (its document, resources and layout) that belongs to the JavaScript `Vm` of its scripts.
9. **`browser`** shows pages in a window or renders them headless. Its toolbar is an HTML page drawn by the same engine.

## Changes and frames

A change to the document marks what it invalidated: styles, layout or only paint. Nothing is recomputed until a script asks for a result, such as `offsetWidth`, or a frame is due. Frames run animations and `requestAnimationFrame` callbacks, then bring styles and layout up to date, then paint.

## JavaScript

```mermaid
flowchart LR
    source --> lexer --> parser --> scope[scope analysis] --> compiler --> interp[interpreter]
    interp <--> heap[(heap)]
```

- Source becomes a syntax tree, then bytecode for a register machine. There is no just-in-time compiler.
- Variables that no closure captures live in registers. The rest live in environments on the heap.
- Objects live in arenas and are addressed by index. A mark-and-sweep collector frees them. It runs only between instructions, when every live value can be found.
- Regular expressions have their own compiler and backtracking matcher.

### Web APIs

Most interfaces are written in JavaScript, in [`crates/engine/src/js/boot`](../crates/engine/src/js/boot), on top of small native functions in Rust. The files run once for each new global object, share one closure, and leave only the standard names behind. An interface written this way behaves like one that is built in, including its property attributes and error messages.

## Threads

| Thread | Work |
| --- | --- |
| Window | The interface, and the scripts, layout and painting of all pages |
| Fetch pool | Requests and image decoding |
| One per worker | A `Vm` and event loop of its own |
| Two per WebSocket | One reads, one writes |

Message ports connect threads through one table for the whole program ([`post.rs`](../crates/engine/src/post.rs)). A port is a number there, with the messages that wait for it.

There is one process. Chromium's separation of sites into sandboxed processes has no counterpart yet, which is the main reason not to trust Rustium with anything private.
