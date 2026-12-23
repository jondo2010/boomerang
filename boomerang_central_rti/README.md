# Boomerang central RTI

The central RTI coordinates a fixed roster of hosted Federates.
The server uses the image schema from `boomerang_runtime_types` and the wire protocol from `boomerang_federated`.
Its default build has no scheduler dependency.

## Compiled execution

Use `CompiledRti::coordinated` for coordinated startup and shutdown.
The compiler supplies the immutable route tables and the shared coordination fingerprint.
Each member checks the fingerprint and the dense route mapping during admission.
The RTI verifies the sender for each route.
The ordered TCP stream delivers payloads before dependent grants.
Members admit these payloads before they use the grant.
A member reports completion only after all participating Enclaves finish the corresponding work.

The hosted transport uses bounded Postcard frames.
Configure a positive operation timeout for admission, partial frames, stalled writes and terminal flushing.
A healthy inactive session can wait indefinitely.
Unexpected link loss fails the session.

See the [deployment example](../examples/deployment) and [protocol](../docs/federated-protocol.md).
The `compiled::in_memory` adapters support protocol tests.

## Coordination tracing

Enable `bounded-tracing` for bounded capture of `boomerang::coordination` events.
Install a `tracing_bounded::BoundedSubscriber` in the application.
Keep a prepared producer guard on each application thread that emits events.
Check event and lifecycle loss counters after capture.
The conformance tests exercise worker preparation and ordered transport over TCP.

```sh
cargo test -p boomerang_central_rti --features bounded-tracing --test conformance
```
