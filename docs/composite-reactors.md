# Composite reactor architecture

This document defines the internal contract for composite reactor authoring, topology installation and portable execution.
**MUST** and **MUST NOT** specify requirements for implementations.
The [book](../book/src/composite-reactors.md) describes the public API.

## Ownership and lifetime

A reactor declaration owns the internal connections of each configured instance.
Selecting a different implementation of the declaration MUST preserve that topology.
The application owns connections between roots and controls deployment.

The host MUST retain the declaration's typed wiring function when it erases the configured component type.
It MUST construct the port views from the configured instance and its direct children.
It MUST NOT configure a child again to recover its interface.

`Reactor::connections` defaults to an empty iterator.
The builder MUST consume the declarations once per instance in iterator order.
The iterator can borrow the views during installation.
A `Connection` MUST own its pending links or its construction error independently of those views.
The declaration MUST NOT require access to a mutable topology builder.

## Derived declarations

`#[interface(...)]` MUST expose the same typed ports and reaction selectors as an equivalent `#[derive(Interface)]` struct.
Each port MUST inherit the reactor's visibility.
The derive MUST initialize each port and each fixed bank member with its default value.
It MUST reject duplicate port names, inline port initializers and combinations with `#[reactor(interface = ...)]`.

`#[derive(Reactor)]` MUST combine inline `#[children]` and `#[resources]` into one private resource group.
The group MUST preserve field names and the selection rules of `#[derive(Resources)]`.
The derive MUST reject duplicate names and combinations of inline fields with an explicit resource type.
The reactor struct retains only application state.

The generated `configure` MUST borrow the parent configuration as `config`.
It MUST construct children in list order, then initialize other resources in list order.
Each child defaults to unit configuration. Other resources default to `Default::default()`.
A fixed child bank MUST consume one configuration per member in index order.
The first construction error MUST stop configuration and propagate to the caller.

`#[connections]` MUST emit a builder-only `Reactor::connections` method with the existing typed views.
The method MUST evaluate the connection expressions in list order.
An explicit resource group can also use this attribute.

## Endpoint identity and direction

The interface and resource projections MUST derive endpoint identities from the configured tree.
The parent view exposes the instance's own interface.
The child view MUST expose only the public interfaces of direct children, including children in nested resource groups.
It MUST NOT expose descendant resources through a child's interface.
Explicit application path lookup remains available through `ApplicationBuilder::ports`.

The [typed constructors](../boomerang/src/topology/connections.rs) MUST enforce identical payload types and the following role pairs before type erasure.

| Source | Destination | Compiler operation |
| --- | --- | --- |
| Parent input | Direct child input | Input forwarding |
| Direct child output | Parent output | Output forwarding |
| Child output | Child input | Output to input connection |

Root handles have the same roles as child handles for application wiring.
The constructors MUST reject every other pair, including a parent input connected directly to a parent output.
The compiler determines whether a specific connection is legal in the complete hierarchy.
Equal payloads, equal interface types and matching field names do not establish endpoint identity.

## Bank projection and expansion

A child bank of width `N` with a port bank of width `M` has shape `[N, M]`.
The member view `children.nodes[i].out[j]` and the field view `children.nodes.out[i][j]` MUST identify the same port.
Both views MUST preserve field visibility and numeric bank order.
The facade collector records a `BankProjection` for each child and port member.
Its `BankMember` stores the index and total width.
Reusable contracts collect fixed banks through `InterfaceFields::bank` before the application selects an implementation.
The deferred draft retains the same projection when it declares those ports.
Manual declarations and facade plans use the same trigger and argument expansion.
Explicit `ReactorDeclaration` imports recover membership from indexed names at the import boundary.
The builder groups port fields and bank members once per configured declaration.
`PortView::field` selects a field in that layout.
`PortView::members` visits the bank in numeric order.
`InstanceView::bank` provides the same order for child instances.

The [host collector](../boomerang_builder/src/authoring/collect.rs) and [portable visitor](../boomerang/src/portable/mod.rs) MUST track child and port indices independently.
Each visitor MUST validate the local port index against the current child's width.
It MUST restore the outer index on child exit.
Connection projections MUST NOT change the rank of reaction arguments.

| Operation | Required expansion |
| --- | --- |
| `connect` | Pair corresponding endpoints at each dimension. |
| `broadcast` | Repeat one scalar source for every destination leaf. |
| `flatten` | Visit all ports of each child before advancing to the next child. |

Pairing MUST reject unequal ranks and unequal corresponding dimensions.
Rust MUST reject unequal fixed array lengths when both operands retain their static dimensions.
The builder MUST check dynamic, mixed and flattened widths before publication.
For nested banks, it MUST compare each corresponding row independently.
Equal totals do not imply equal shapes.
Expansion MUST NOT truncate a bank or introduce implicit fan-in.

## Timing

Each declaration has one logical delay, initially zero.
`Connection::after` replaces that delay.
Expansion MUST apply the delay once to each emitted edge, including forwarding edges.
Zero delay MUST preserve the full logical tag.
Positive delays on successive edges MUST accumulate along the route.
Installation MUST reject delays outside the compiler's representable range.
Explicit application connections retain access to physical timing through `connect_with_semantics`.

## Installation and failure boundaries

Live hosted preparation and metadata collection MUST use the same [installation path](../boomerang/src/topology.rs).
The [compiler draft](../boomerang_builder/src/compiler/authoring.rs) owns the transaction.

Call `ComponentTreeBuilder::insert` with `None` for the root.
Move each `ConfiguredComponent` into the tree when the tree owns the definitions.
To reuse a definition across several instances, pass references for all definitions in that tree.
The installed directory can outlive the borrowed definitions.
Hosted and metadata installation MUST call `insert_child` with the parent node and the projected `ChildHandle`.
The parent plan uses the same `ChildKey` for the child configuration and its projected handle.
Explicit declaration imports can pass `Some(&parent)` and a local name to `insert`.
The builder rejects a parent handle from another tree.
Manual declarations use `ReactorBuilder::child` or `ReactorBuilder::child_bank`.
Use `ComponentTreeBuilder::insert_child` with the resulting `ChildHandle`.
The builder MUST reject a child handle from a different parent definition.
Parent handles define the hierarchy. Paths support lookup and deterministic traversal.

1. `TopologyDraft::install_tree` stages the root and its descendants in parent-first order.
   The draft MUST check every parent for missing children before the first wiring callback.
2. The draft invokes each wiring callback from `ComponentTreeBuilder` against the complete staged tree in component order.
3. `connections::expand` materializes pending links in declaration order. It propagates deferred shape and delay errors.
4. `TopologyDraft::stage_links` checks builder ownership and declaration identity against the staged and committed instances.
5. The draft assigns boundary ordinals per ordered endpoint pair. It stages ordinal updates with the corresponding edges.
6. The builder publishes the tree and its bindings only after all staging checks succeed.

A failed installation MUST leave no new instances, selections, bindings, live exports, edges or ordinal updates.
The caller MUST be able to retry with the same instance name.
Wiring errors MUST identify the affected instance.
Width errors MUST report both widths and identify the failing row for nested mismatches.

`ApplicationBuilder::connections` MUST apply the same atomicity guarantee to one application batch.
A failed batch MUST preserve previously committed components and edges.
Existing scalar connection and forwarding methods MUST retain their semantics.

Successful installation establishes local validity.
Topology finalization and compilation remain responsible for global hierarchy, writer conflict and causality checks.
The transaction guarantee ends before the consuming `finish` operation.

## Feature and execution boundaries

The builder prelude MUST export `ReactorPorts`, `ReactorChildren`, `Connection`, `connect`, `broadcast` and `FlattenPorts`.
Both host and target preludes MUST export `builder_only`.
The Boomerang facade MUST control feature selection for shared declarations independently of the consuming crate's feature names.

The host lowers declarations into existing compiler edges for both live and generated applications.
Generated targets MUST NOT construct connection declarations or require builder projection bounds.
Portable execution MUST preserve `no_std` compatibility and MUST NOT require an allocator for composite wiring.
The portable visitor MUST use bounded state and borrowed compiled paths.

## Conformance evidence

| Contract | Verification |
| --- | --- |
| Payload, role and fixed width rejection | [Compile-fail examples](../boomerang/src/topology/connections.rs) |
| Fan-out, indexed delivery and retry after a width error | [Hosted wiring tests](../boomerang/tests/wiring.rs) |
| Instance isolation, broadcast, flattening and accumulated delays | [Shared fixture](../tests/authoring/shared/src/composite.rs) under [live](../tests/authoring/live/tests/composite.rs) and [generated](../tests/authoring/generated/tests/composite.rs) execution |
