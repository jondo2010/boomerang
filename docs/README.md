# Developer documentation

Follow the [identity and storage design rules](identity-and-storage.md) when choosing IDs, handles, keys and containers.

Start with the [architecture](architecture.md) to follow a connection from its Rust declaration to execution.
The [composite reactor contract](composite-reactors.md) defines endpoint identity, bank expansion and atomic topology installation.
Use the [central RTI protocol](federated-protocol.md) when you change the codec, transport or grant algorithm.

For application development, start with the [book](../book/src/SUMMARY.md) or the [runnable examples](../boomerang/examples/README.md).

## Preview the book

Install mdBook and the [Lini preprocessor](https://github.com/monfa-red/mdbook-lini).

```sh
cargo install mdbook --locked
cargo install mdbook-lini --version 0.5.7 --locked
```

Run `mdbook serve book` from the repository root.
Write [Lini](https://lini.rs/docs/) directly in a Markdown code block with the `lini` language tag.
The preprocessor converts each diagram to inline SVG during the build.
See the [quickstart](../book/src/quickstart.md) for a working example.

````markdown
```lini
{
  {{#include ../../boomerang_builder/src/compiler/diagram/orbit.style}}
  fill: --paper; gap: 96;
}
|signal#source| "source"
|processor#sink| "sink"
source -> sink "u32"
```
````

The include path is relative to a chapter in `book/src/`.
The website and the reactor diagram generator use the same [stylesheet](../boomerang_builder/src/compiler/diagram/orbit.style).

## Generate reactor diagrams

Call `compiled.topology().create_lini_graph()` for a single self-contained source.
For explicit layout selection, use `compiled.topology().lini_diagram(LiniLayout::Split)`.
The returned `LiniDiagram` contains the main source and a map of detail sources by alias.
Both types live in `boomerang::builder::compiler`.
The generator requires no external process. The Lini CLI renders the result.

See [the runner examples](../book/src/diagnostics.md#inspect-the-reactor-graph) for command-line use.
Run `bash scripts/check-lini.sh` to check the generated diagrams with Lini 1.2.0.

## Planned work

- [Optional host services and recovery fixtures](scheduler-s6-recovery.md)
- [Open federation work](federated-deployment-roadmap.md)

These plans describe capabilities outside the current execution contract.
