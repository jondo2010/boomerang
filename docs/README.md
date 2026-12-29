# Developer documentation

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
source -> sink "u32"
```
````

## Planned work

- [Optional host services and recovery fixtures](scheduler-s6-recovery.md)
- [Open federation work](federated-deployment-roadmap.md)

These plans describe capabilities outside the current execution contract.
