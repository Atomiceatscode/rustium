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

- Source becomes a syntax tree, then bytecode for a register machine. Functions that run often are compiled to x86-64 machine code.
- Variables that no closure captures live in registers. The rest live in environments on the heap.
- Objects live in arenas and are addressed by index. A mark-and-sweep collector frees them. It runs only between instructions, when every live value can be found.
- Regular expressions have their own compiler and backtracking matcher.

### Web APIs

Most interfaces are written in JavaScript, in [`crates/engine/src/js/boot`](../crates/engine/src/js/boot), on top of small native functions in Rust. The files run once for each new global object, share one closure, and leave only the standard names behind. An interface written this way behaves like one that is built in, including its property attributes and error messages.

## Threads

| Thread | Work |
| --- | --- |
| Window | Input and showing pictures |
| Browser | Tabs, history and the interface, which is a page of its own |
| Pages | Scripts, layout and painting of the pages of one site, in its process |
| Fetch pool | Requests and image decoding |
| One per worker | A `Vm` and event loop of its own |
| Two per WebSocket | One reads, one writes |

Message ports connect threads through one table for the whole program ([`post.rs`](../crates/engine/src/post.rs)). A port is a number there, with the messages that wait for it.

## Processes

The process that is started first has the window, the tabs with their history, the network, cookies and the right to read files. For each site it starts another one in a Windows app container, which may do none of that ([`gate`](../crates/gate)), and which cannot reach into the others. They talk through pipes: a question with an answer, a message without one, or news for somebody who listens. The rest of the code hardly notices. `net::Client`, the sockets of `rtc`, and `media::desk` with the clipboard, cameras and dialog boxes ask the other process if there is one, and do the work themselves if not (`--no-sandbox`).

The browser ([`ui.rs`](../crates/browser/src/ui.rs)) sends orders, such as to load something for a tab or to press a key, and the pages ([`view.rs`](../crates/browser/src/view.rs)) say what they are called, where they want to go, and which lines of their picture are new. If a document turns out to be of another site after its redirects, it is handed to the process of that site. One process is always ready for the next site, and a few stay for sites that were left. When one crashes, its tabs say so, and the rest goes on.

What comes from the pages is not trusted: files only open if the user has picked them, cameras only after the user has agreed, and a page cannot claim an address of another site. Frames of other sites are still in the process of the page around them.

What sites store is in memory in their process, and each change is also written to the end of a log ([`saved.rs`](../crates/engine/src/saved.rs)). The first process has these logs ([`keep.rs`](../crates/gate/src/keep.rs)) in a directory for each site, so a site cannot even ask for those of another. It also saves the cookies, encrypted by Windows for the user, and the HTTP cache ([`disk.rs`](../crates/net/src/disk.rs)), one file for each body. They are in `%LOCALAPPDATA%\Rustium\User Data` unless `--user-data-dir` says otherwise; `--incognito`, `--headless` and `--no-sandbox` keep nothing.

Without a window (`--headless`), there is one such process for the page.
