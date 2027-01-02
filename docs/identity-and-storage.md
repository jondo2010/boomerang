# Identity and storage design rules

Apply these rules across the workspace, including macros, generated code, host tools, and portable targets.

## Choose ownership by lifetime

Prefer a single owner. Move data when ownership transfers. Borrow data for temporary access.
Use `Arc` when independent owners need the same allocation and their lifetimes overlap.
Identify those owners before adding a reference count.
For example, a hosted export and a compiled image can each outlive the component that supplied their declaration.
A method borrows its plan because the plan owns all fields and bank memberships.
Use a typed issuer identity for handle validation when the handle does not need to retain the issuer.

## Choose the identity by its lifetime

| Purpose | Representation | Owner |
| --- | --- | --- |
| Identify an entity across builds, configurations, recordings, or processes | Stable identity such as `ComponentInstanceId`, `ReactionId`, or `PortId` | `boomerang_identity` |
| Identify a slot within an implementation | `BindingSlotId<T>` with the appropriate marker | `boomerang_identity` and the descriptor owner |
| Reference an entry in one table | A typed key issued by that table | The module that defines the table |
| Share an execution index between compiler and target | Image keys such as `ReactionIndex` or `PortIndex` | `boomerang_runtime_types` |
| Refer to a declaration or installed port during authoring | A handle that preserves ownership, direction and payload type | `boomerang_builder` |

Use the types in [boomerang_identity](../boomerang_identity/src/lib.rs) for stable identities.
Build hierarchical identities with `StablePath` and its segment operations.
Accept names at declaration, import and explicit lookup boundaries.
Resolve them once and carry typed references through subsequent operations.
Keep a name index when callers need lookup by name.
Use stable IDs for persistence, configuration and wire formats. Never persist a process-local index as an identity.

## Choose the key by its domain

Check existing keys before adding one.
Reuse a key when both tables address the same entities in the same order under the same owner.
Introduce a distinct key when a mix-up can select a different entity.
Document the difference at the key definition.

For example, a method can occur in many reactor instances.
`MethodIndex` selects a signature in one implementation. `ReactionIndex` selects a reaction in one compiled Enclave.
Compilation can reorder reactions or merge port storage. Record the mapping explicitly.

Check the issuing owner when handles can cross tables of the same type.
Preserve generation checks when rollback or reuse can invalidate a handle.
A failed transaction must never make an old handle valid on retry.

## Store and access entries

- Use [tinymap](../boomerang_tinymap/README.md) for dense tables and its secondary maps for sparse subsets of an existing key domain.
- Let the owning table issue keys. Carry those keys through lookup, iteration and projection.
- Use builders and sealed tables when construction ends before consumption. Borrow views when the backing storage varies.
- Use maps keyed by stable IDs for external lookup or canonical ordering where those semantics matter.
- Keep raw index conversions inside documented representation adapters or diagnostic serialization.
- Avoid numeric comparisons across key domains, string round trips and manual indexing through integer casts.

Verify the relevant boundaries with existing fixtures.
Examples include foreign handles, failed installation followed by retry, reordered declarations and portable target isolation.
