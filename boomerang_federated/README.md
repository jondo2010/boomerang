# boomerang_federated

Portable `WireTag`, `WireDelay`, bounded canonical frames, and payload codecs for
compiled Boomerang coordination. Tags use explicit infinity sentinels, nanosecond
offsets, and architecture-independent microsteps. Tag serialization and canonical wire codecs are
unconditional; the `serde` feature additionally enables `WireDelay` serialization.

`wire` borrows caller-owned buffers and compiled typed member/route tables. Its
session admits an exact closed-world channel profile before dense references and
fails closed on errors. `PostcardCodec` supports sealed allocation-free values,
with compile-time encoded limits and caller scratch for canonical validation.

`reports::ReportState` tracks one central RTI participant's latest suppressed
next event tag (NET). The scheduler supplies the accepted grant horizon.
The participant serializes report decisions with payload submission.
A tighter downstream bound (DNET) restores the original revision unless
a cumulative completion report (LTC) already covers it.

The crate owns no topology, sockets, queues, RTI grant state, or scheduler.
Hosted I/O and task orchestration belong to `boomerang_central_rti`. Production
builds use `no_std` and require no allocator. The optional `conformance` feature
uses the standard library for the test oracle and fault scheduler.
See [the protocol](../docs/federated-protocol.md) for the wire format and bounds.
