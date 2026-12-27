# Reusable composite reactors

## API for hierarchy.rs

The application instantiates the complete hierarchy with the existing component API.

```rust
fn execute(runner: Runner) -> anyhow::Result<Run> {
    let mut app = TopologyBuilder::new("hierarchy")?;
    app.component::<Hierarchy>("main", ())?;
    runner.run(app.finish()?)
}
```

The following excerpts show the two manual `Reactor` implementations in `boomerang/examples/hierarchy.rs`.
Keep the existing interfaces, resources, state and reactions.
The prelude provides all the connection types.

```rust
use boomerang::prelude::*;

impl Reactor for GainContainer {
    type Interface = ContainerPorts;
    type Resources = Inner;
    type Config = ();

    fn configure(_: &()) -> Result<Inner, Error> {
        Ok(Inner { gain: Child::new(2)? })
    }

    fn connections(
        ports: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&ports.inp, &children.gain.inp),
            connect(&children.gain.out, &ports.out),
            connect(&children.gain.out, &ports.out2),
        ]
    }
}

impl Reactor for Hierarchy {
    type Interface = ();
    type Resources = Children;
    type Config = ();

    fn configure(_: &()) -> Result<Children, Error> {
        Ok(Children {
            source: Child::new(())?,
            container: Child::new(())?,
            print: Child::new(())?,
            print2: Child::new(())?,
        })
    }

    fn connections(
        _: &ReactorPorts<Self>,
        children: &ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = Connection> {
        [
            connect(&children.source.out, &children.container.inp),
            connect(&children.container.out, &children.print.inp),
            connect(&children.container.out2, &children.print2.inp),
        ]
    }
}
```

### Prelude contract

The existing `use boomerang::prelude::*;` import supplies the complete composite wiring API.
With the `builder` feature, re-export `ReactorPorts`, `ReactorChildren`, `Connection`, `connect` and `broadcast` from the prelude.
Include any public extension traits needed for bank operations such as `.flatten()`.
The aliases avoid collisions with common local types such as `Ports` and the existing `Children` in this example.
Keep role markers and compatibility traits internal to the wiring API.
Rust gives local names precedence over glob imports.
Rename the local `broadcast` runner in `connection_helpers.rs` if that example adopts the free function.

### Migration result

Remove the path lookups and six external wiring calls from `execute`.
Both receivers must still observe exactly one value of 2 at `Tag::ZERO`.

## Scope

The design starts at upstream `main` commit `21179796d1cd11e91c0ac7868a64bce7ff1f54e1`.
It has no dependency on #294. Leave the vision-tracker branch and example untouched.

A reactor declaration owns its internal connections for every instance and every implementation of that declaration.
A parent sees only its direct children's public interfaces.
Applications retain explicit wiring, placement and the existing path lookup API.
The change does not enforce privacy against legacy path lookup.
It introduces no new runtime graph, scheduler semantics, configuration language or deployment policy.

## Approaches

- **Selected.** A separate `Reactor::connections` method returns declarations.
  It uses configured handles without exposing a mutable builder.
  Existing reactors inherit an empty iterator.
- Wiring inside `configure` needs symbolic handles before the compiler assigns endpoint identities.
  It also changes the existing configuration contract.
- A separate composite trait needs a way to discover optional implementations during generic installation.
  A mutable callback also couples declarations to builder state.

Use generic free functions that return one concrete `Connection`.
Rust checks endpoint types before the constructor erases them.
Arrays can then mix payload types, widths, forwarding and delays.
Generic tuple structs need explicit conversions for heterogeneous arrays.
Heterogeneous outer tuples require a collection trait and a tuple arity limit.

## Connection contract

The builder consumes the iterator once per configured instance.
The method can borrow its arguments during iteration.
Each item owns the endpoint identities and timing information needed after iteration.
The iterator can return an array, a vector or an iterator adapter.
An empty default uses `core::iter::empty::<Connection>()`.

```rust
app.connections([
    connect(&source.ports.out, &container.ports.inp),
    connect(&container.ports.out, &sink.ports.inp).after(delay),
])?;
```

Keep `app.connect`, `connect_after`, `connect_with_semantics`, `forward_input` and `forward_output` compatible.
Use the same endpoint checks and edge construction for equivalent operations.
Keep legacy forwarding available for path handles whose types lack parent information.
The new free functions require typed roles. Application root handles have the same external roles as child handles.

| Source | Destination | Meaning |
| --- | --- | --- |
| Parent input | Child input | Forward into a direct child |
| Child output | Parent output | Forward out of a direct child |
| Child output | Child input | Connect peers, including existing legal self-connections |

Use sealed compatibility traits for these pairs with identical payload types.
Reject all other pairs, including direct parent input to parent output.
Keep the parent and child views distinct even when both use the same interface.
Never infer endpoint identity from the payload type or a reaction parameter name.

`connect` pairs corresponding endpoints. `broadcast` sends one scalar source to every destination of a bank.
Both support all three direction pairs. Neither permits implicit fan-in.
Each call returns one declaration regardless of width.
`.after(core::time::Duration)` applies one logical delay to each expanded edge.
Zero preserves the tag. Positive delays on successive edges accumulate.
Use the existing delay range check. Report overflow during installation.
Physical timing remains available through the existing explicit application API.

## Banks

For `[Child<Filter<M>>; N]` with output field `[Output<T>; M]`, preserve both dimensions.

```rust
[
    connect(&ports.inp, &children.filters.inp),
    connect(&children.filters.out, &children.gains.inp).after(delay),
    broadcast(&children.clock.tick, &children.gains.enable),
    connect(&children.gains.out, &ports.out),
]
```

Here the filter and gain data banks have matching shapes. Each gain has a scalar enable input.
The clock payload matches the enable payload.

- `filters[i].out[j]` and `filters.out[i][j]` identify the same endpoint.
- Expose indexed members and projected fields from the same derived interface.
  Preserve field visibility. Support ordinary slice operations such as `windows(2)` on the member view.
- Generate both views during construction. Share identities without self-referential borrows or payload copies.
  The builder can duplicate lightweight handles.
- Check matching fixed dimensions through shared const parameters. Reject rank mismatches.
  Check dynamic dimensions and mixed fixed/dynamic widths before adding any edge.
  Compare corresponding rows for configuration-dependent inner widths.
  Never truncate through unchecked `zip`.
- Provide explicit `connect(children.filters.out.flatten(), &collector.inp)` in outer-index-first order.
  The flat view borrows the endpoints. Check its total width during installation when stable Rust cannot express the product.
  Retain existing fixed array indexing and dynamic `Bank<T>` behavior.

### Nested indices in the baseline

The baseline host collector rejected a second active index in `boomerang_builder/src/authoring/collect.rs`.
The portable checker in `boomerang/src/portable/mod.rs` also tracked only one active index.
`Child::visit` visits the child interface while the outer bank index remains active.
Consequently, generated field views alone cannot support `filters[i].out[j]`.

Track the child index and its local port index separately in both visitors.
Validate the inner width relative to the current child. Restore the outer index on child exit.
Use bounded state and borrowed compiled paths on the portable target.
Retain the full indexed identity for each leaf.
Build the two-dimensional wiring view from the ordered child handles and each child's own port handles.
Keep existing one-dimensional reaction projections intact. Do not implicitly flatten nested banks into a reaction argument.
This change only requires nesting across the child boundary.
Verify this case on both visitors with different outer and inner widths to expose index swaps.

## Integration and failure handling

1. Extend `Interface` and `Resources` projections in `boomerang_macros/src/authoring`.
   Reuse `InterfacePorts` and `PortField` in `boomerang/src/topology.rs`.
   Project children through field traits, including arrays, banks and nested resources.
   Exclude private non-child resources from the public wiring surface.
   Support unit interfaces and empty resources.
2. Keep `Reactor::configure` and `Child::new` unchanged.
   Capture a typed wiring function for each declaration before hosted or metadata traversal erases its type.
   Store that function alongside the pending component. Do not consume child configuration twice.
3. Pass pending components and their functions through the shared `TopologyBuilder::install_tree` path.
   Use the same operation for hosted preparation and `metadata::Collection`.
   Resolve all instance identities before invoking any wiring function.
   Build each view from the staged instance and its direct children in numeric bank order.
4. Extend `TopologyDraft::component_tree` in `boomerang_builder/src/compiler/authoring.rs` to stage connections before commit.
   The baseline `link` checked committed handles. Factor its checks and boundary numbering into a path that also accepts this transaction's handles.
   Preserve builder ownership and declaration identity checks.
   Process instances deterministically. Preserve declaration order within an instance.
5. Expand declarations into existing compiler edges. Validate shapes before expansion.
   Stage ordinal changes with edges. Commit handles, selections, bindings and live exports only after successful installation.
   Apply the same all-or-nothing rule to a new `app.connections` batch.
   An installation failure must permit retry with the same instance name.
6. Keep global checks at `finish` and compilation, including hierarchy, writer conflicts and causality.
   Do not promise rollback after a consuming `finish`.
   Include the instance and endpoint context in installation errors. Include both shapes for width failures.

## Shared source and portable execution

Build-host declarations must work with both `hosted` and metadata-only `builder`.
Generated targets consume compiled edges. They never construct connection declarations.
Preserve the existing portable configuration contract. Dynamic `Bank<T>` remains builder-only where it already has that restriction.

For shared modules, use the facade-controlled attribute `#[builder_only]` on the method.
Use the existing `__builder_items!` feature selection mechanism.
Export the attribute through the prelude on both host and target so shared source needs no extra imports.
This avoids assuming the consuming crate has a feature named `builder`.
Keep projection bounds off target-only reactor implementations.
Keep existing leaf reactors and manual resource implementations usable without new mandatory declarations.

## Verification

- Compile the migrated hierarchy and shared bank fixture with only the prelude for composite wiring.
  Exercise `connect`, `broadcast` and flattening across these examples to detect missing re-exports.
- Reuse `boomerang/tests/wiring.rs` for hierarchy fan-out, broadcast and indexed multiports.
  Migrate examples only during implementation. Keep coverage of application wiring.
- Reuse compiler hierarchy and delayed route tests for their existing contracts.
  They do not prove delayed forwarding through a composite.
- Exercise one shared declaration twice with distinct inputs in hosted and generated execution.
  Verify isolation, both forwarding directions, broadcast delivery and exact accumulated tags.
  Include a routed case to detect duplicate delay application.
- Use focused compile-fail cases for wrong payloads, invalid endpoint roles and unequal fixed widths.
  Use a positive generic fixture for mixed declarations, projection equivalence and nested bank order.
- Exercise a dynamic width failure after a valid declaration. Retry with the same name.
  This detects truncation and partial publication.
- Check builder-only, hosted and portable builds with the existing project checks.
  Verify that the generated target needs no allocator for wiring or execution.

The [banked loopback](../boomerang/examples/connection_to_self_multiport.rs) connects three nodes with four ports each.
The [shared fixture](../tests/authoring/shared/src/composite.rs) checks broadcast, flattening and delayed forwarding in both execution paths.
