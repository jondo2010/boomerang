# Portable deployment and logical time contracts

This crate owns borrowed image records, typed indices, identity wrappers, modal values, and checked image views.
It validates immutable deployment tables without runtime state or allocation.

[Logical time](crate::time) defines the executable tag and checked successor operations.
Both the scheduler and reactor methods use the same [Tag](crate::time::Tag).
A tag contains a logical offset and a microstep. It requires no physical clock.

The crate uses `no_std` and has no default features.
The optional `serde` feature supports serialization derives without allocation.

This boundary proves contract portability.
It does not establish allocator-free scheduler linkage.
