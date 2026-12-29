# Composite reactors and port connections

A composite reactor owns its children and the connections between them.
An application can use the composite through its public ports.
The application needs no knowledge of the children.

Run the hierarchy example from the repository root.

```sh
cargo run -q -p boomerang --example hierarchy -- --fast-forward
```

The source sends `1`. A gain multiplies it by two.
Two receivers each print `Received 2` at the same logical tag.

## Forward ports across a boundary

Open `boomerang/examples/hierarchy.rs`.
The example imports the wiring API with `use boomerang::prelude::*;`.
The container exposes one input and two outputs.
Its private resources declare one child.

```rust,ignore
{{#include ../../boomerang/examples/hierarchy.rs:49:84}}
```

`configure` supplies the gain factor to `Child::new`.
Each container instance gets its own gain.
Use `.select::<Implementation>()` to select another implementation of the same child declaration.
Use `app.register::<Implementation>("name")?` for explicit hosted registration.

`connections` returns declarations in source-to-destination order.
The derives generate two views from the existing fields.
`ReactorPorts<Self>` exposes the container's ports from the inside.
`ReactorChildren<Self>` exposes each direct child's public ports.

| Source | Destination | Effect |
| --- | --- | --- |
| Parent input | Child input | Forward a value into the composite |
| Child output | Parent output | Forward a value out of the composite |
| Child output | Child input | Connect ports at the same level |

Rust checks the endpoint roles and payload types.
A parent input cannot connect directly to a parent output.
A child output can feed multiple destinations.
A reaction can also write to a direct child input with a selector such as `#[write(gain.inp)]`.

## Compose the application

The enclosing reactor connects the source and both receivers to the container.
It never accesses the gain.

```rust,ignore
{{#include ../../boomerang/examples/hierarchy.rs:107:141}}
```

The application now needs only one component.

```rust,ignore
{{#include ../../boomerang/examples/hierarchy.rs:146:150}}
```

Keep connections between independent roots in the application.
For example, an application can instantiate the container directly.

```rust,ignore
let source = app.component::<Source>("source", ())?;
let container = app.component::<GainContainer>("container", ())?;
let sink = app.component::<Print>("sink", ())?;
app.connections([
    connect(&source.ports.out, &container.ports.inp),
    connect(&container.ports.out, &sink.ports.inp),
])?;
```

The builder checks the whole batch before it publishes any connections.
Existing calls to `app.connect`, `app.connect_after`, `app.forward_input` and `app.forward_output` remain valid.
Use `app.ports("main/child")?` for an existing topology that needs explicit path lookup.

## Connect banks

Run the loopback example.

```sh
cargo run -q -p boomerang --example connection_to_self_multiport -- --fast-forward
```

The example declares three nodes. Each node has four input ports and four output ports.
One declaration connects all twelve pairs.

```rust,ignore
{{#include ../../boomerang/examples/connection_to_self_multiport.rs:55:82}}
```

`children.nodes[i].output[j]` and `children.nodes.output[i][j]` select the same port.
The first index selects a reactor. The second selects a port on that reactor.

- Use `connect` to pair equal shapes in index order.
- Use `broadcast(&source.out, &workers.input)` to send one value to every destination.
- Use `connect(children.nodes.output.flatten(), &ports.output)` to connect the two-dimensional bank to twelve flat outputs.

Flattening visits all ports of the first reactor before the next reactor.
Rust checks fixed array lengths at compile time.
The builder checks configuration-dependent widths and flattened lengths during installation.
If widths differ, installation fails without discarding any unmatched lanes.

### Connect a bank to individual ports

Use an array of port references to select the destination order.
In `examples/parallel-fanout`, the composite exposes one result per worker.
The destination receives these results through four named inputs.

```rust,ignore
{{#include ../../examples/parallel-fanout/topology.rs:9:19}}
```

The first worker sends its result to `first`. The last worker sends its result to `fourth`.
The generated callback reads each input as a scalar.

## Add a logical delay

Append `.after(delay)` to a connection or broadcast declaration.
The delay applies once per edge, including each forwarding edge.
A zero delay preserves the logical tag.

The shared example in `tests/authoring/shared/src/composite.rs` broadcasts an input to two banks of three ports.
Its input delay is 2 ns. Its output delay is 3 ns.
The receivers observe all six values at 5 ns when the source publishes at time zero.

```rust,ignore
{{#include ../../tests/authoring/shared/src/composite.rs:87:97}}
```

Use `#[builder_only]` on the method when the same source also compiles for a portable target.
The host constructs the graph for live execution or code generation.
The generated target runs the compiled schedule without constructing connection declarations.
