# Developer documentation

Start with the [architecture](architecture.md) to follow a connection from its Rust declaration to execution.
The [composite reactor contract](composite-reactors.md) defines endpoint identity, bank expansion and atomic topology installation.
Use the [central RTI protocol](federated-protocol.md) when you change the codec, transport or grant algorithm.

For application development, start with the [book](../book/src/SUMMARY.md) or the [runnable examples](../boomerang/examples/README.md).
Run `mdbook serve book` from the repository root to read the book with its Rust listings.

## Planned work

- [Optional host services and recovery fixtures](scheduler-s6-recovery.md)
- [Open federation work](federated-deployment-roadmap.md)

These plans describe capabilities outside the current execution contract.
