# Contributing

Thank you for helping. Rustium is experimental and moves fast, so for anything large, open an issue before writing code.

## Good first contributions

- **A website that looks or behaves wrong.** Use the web compatibility form and say what you expected.
- **A failing test** from web-platform-tests or test262. [Conformance](docs/CONFORMANCE.md) shows where most of them are, and [testing](docs/TESTING.md) how to run them.
- **An item of the [roadmap](docs/ROADMAP.md).**

## Building

You need a current stable Rust toolchain and, on Windows, the C++ build tools of Visual Studio.

```sh
cargo run --release -- https://example.com
cargo test --release
```

Always use `--release` to judge speed. Debug builds are much slower.

## Rules

- **Clean room.** Work from the public standards. Don't open or copy the source code of other browser engines. [CLEAN_ROOM.md](docs/CLEAN_ROOM.md) has the details, and pull requests have to confirm it.
- **Tests stay green.** `cargo test --release` has to pass. Fix a bug together with a test that would have caught it, where that is practical.
- **Follow the specification's names.** Someone with the standard open next to the code should recognise each step.
- **No new dependencies without a reason.** The engine is the point of this project. Libraries are for plumbing.
- **Match the code around you.** The code is not formatted with `cargo fmt`, so please don't reformat files.
- **Comments say why**, not what.

## Pull requests

1. Keep each one to a single change.
2. Start the title with a verb: "Size radial gradients", "Add WebSocket".
3. Say how you checked it: which tests, which pages, what another browser does.

## Conduct

Be kind, assume good intentions, and discuss the work rather than the person. Maintainers may remove comments and contributors that make the project unpleasant for others.
