# Compiled Central RTI Protocol

This note describes the current compiled `central-rti` coordination backend.
Its requests and replies are defined in
[compiled/mod.rs](../boomerang_central_rti/src/compiled/mod.rs), state transitions
in [compiled/state/mod.rs](../boomerang_central_rti/src/compiled/state/mod.rs), and runtime
integration in [hosted member execution](../boomerang_hosted/src/federated/mod.rs).
See [the architecture](architecture.md) for crate ownership.

The hosted framing is experimental and versioned. It is not a stable public
protocol or a guarantee of compatibility between Boomerang versions.

## Trust boundary

The hosted examples use trusted participants on a local loopback network.
They select `SecurityPolicy::None`. The platform must restrict access to the participating processes.
Fingerprints check compatibility. They provide no authentication, message integrity protection or confidentiality.
Do not use this profile across an untrusted network.

## Canonical bounded protocol

[`boomerang_federated::wire`](../boomerang_federated/src/wire/mod.rs) defines the transport-independent
protocol consumed by the hosted Tokio TCP adapter. The canonical codec owns no I/O,
queues, reliability, grant decisions, or executor. It borrows caller-owned buffers and immutable
member/route tables, preserving their actual typed key domains.

A complete frame starts with a big-endian `u32` body length, followed by a Serde-derived
Postcard record: zero flags, then record discriminant 0 (handshake) or 1 (traffic).
The pre-release protocol uses revision 0. The codec uses revision 1.
The handshake fields are protocol `u16`, codec `u16`, coordination `[u8;32]`, epoch `u64`,
incarnation `u64`, mapping `[u8;32]`, and borrowed member text, in that order. Traffic contains
zero epoch/incarnation values followed by the derived message enum. Nonzero reserved fields fail closed.
Postcard uses minimal unsigned varints, ZigZag signed integers, and varint string/byte lengths.
Tags encode Never=0, finite=1 plus `i128` nanoseconds and `u64` microstep, or Forever=2; no padding.

The message envelope encodes direction (`Request=0`, `Reply=1`), followed by its record discriminant:

| Direction / record | Fields after the discriminant |
| --- | --- |
| Request 0 publish / NET | Revision `u64`, optional tag. |
| Request 1 complete / LTC | Tag. |
| Request 2 payload; Reply 2 payload | Route `u32`, tag, borrowed payload bytes. |
| Request 3 confirm idle; Reply 3 idle | Revision `u64`. |
| Request 4 stop; Reply 0 started; Reply 4 stopped | Empty. |
| Request 5 abort; Reply 5 failed | Borrowed diagnostic text. |
| Reply 1 grant / TAG | Revision `u64` and tag. |
| Reply 6 suppress publication / DNET | Tag. |
| Request 6 ready, 9 stopped | Empty. |
| Request 7 request stop | Delay in nanoseconds (`u64`). |
| Request 8 stop ready | Safe exclusive stop floor. |
| Reply 7 start, 8 prepare stop, 10 inputs closed | Empty. |
| Reply 9 commit stop | Common exclusive stop tag. |

PTAG and port ABS have no admitted record in this profile; unknown discriminants are rejected.

Participants always upgrade atomically as a closed world. Protocol, codec, and fingerprint
matching are exact; there is no backward-compatible decoder or version negotiation. Canonical
re-serialization is compared directly against input bytes using a Postcard sink; it allocates no buffer.

The baseline profile permits at most 65,535 encoded payload bytes, 1,024 diagnostic bytes,
255 member-name bytes, and 65,582 total frame bytes. These are encoded-message limits, not
scheduler aggregate storage bounds. Both endpoints match the same compiled channel member, coordination,
protocol, codec, and mapping before interpreting route references. The RTI echoes the channel's
Federate identity; it does not acquire an invented Federate key. The hosted adapter enforces
upstream/downstream message direction before dispatch. Unknown routes, wrong route
ownership, malformed or trailing bytes, and protocol errors terminate the session. Stable names
appear only during preflight; normal route resolution uses the borrowed typed table.

[`PostcardCodec`](../boomerang_federated/src/wire/payload.rs) derives value encoding through Serde
and Postcard 1.x: minimal integer varints, ZigZag signed integers, little-endian IEEE floats,
and UTF-8 strings. Supported values are sealed allocation-free scalars, borrowed strings/bytes,
fixed arrays, and pairs. Architecture-sized integers and allocating collections are excluded.
Each codec declares a compile-time maximum. Decoding checks the byte limit before deserialization,
requires exact consumption, and re-encodes into caller scratch to reject alternate encodings.
The original Postcard error remains available until the hosted adapter normalizes it.

## Coordinated lifecycle

Use `CompiledRti::coordinated` with the [hosted runner](../boomerang_hosted/src/federated/mod.rs).
Each member runs one or more Enclaves on one thread. Every Enclave needs at least one local or network route.
Each route carries at most one value per destination tag.
Local and network routes support immediate delivery and positive logical delay.
The source scheduler adds the delay once and resets the microstep to zero for a positive delay.
The payload carries the destination tag. Completion still refers to the source tag.
The publisher rejects a second value if two source microsteps map to the same destination tag.
Local routes retain a typed lease. Only network routes use wire keys and codecs.
Each local cycle and each cycle between Federates needs positive total logical delay.
The compiler records the shortest nonempty return path for each member on a network cycle.

1. The RTI checks membership and sends `Started` after all members pass admission.
2. Each member initializes its resources and reactor state before sending `Ready`.
3. The RTI sends `Start` after the last ready report. Members still need grant authority to execute.
4. Each member reports the earliest local candidate tag, or idle if no Enclave has work.
5. A grant covers the whole member. The compiler orders sources before their immediate local destinations.
   Each destination admits immediate local values before it checks whether it has work at this tag.
   After all due Enclaves finish, the runner admits delayed leases to the destination schedulers before reporting completion.
   A delayed delivery can therefore target an Enclave that already ran at the source tag.
6. Payloads precede completion on the same stream. Other members advance independently within their grants.

A graceful request from any member initiates shutdown.
Each Federate sends the shortest delay requested by reactions at the selected tag.
The delay must fit in `u64` nanoseconds. An unrepresentable delay fails the session.

1. The RTI broadcasts `PrepareStop` on the first `RequestStop`. It keeps the shortest delay requested before all members pause.
2. Each member finishes selected work. It sends the greatest safe boundary across its Enclaves in `StopReady`.
   This boundary must exceed every destination tag already admitted on a local route.
3. Members pause execution but continue to admit ordered payloads while awaiting the decision.
4. The RTI selects the greatest reported floor. It raises that floor past every remaining in-transit tag.
   The RTI then adds the selected delay once. Zero preserves the floor. A positive delay resets the microstep to zero.
   Arithmetic overflow fails the session.
5. The RTI broadcasts `CommitStop`. This cutoff overrides earlier grants. Ordinary work must remain strictly below it.
   During draining, publishers discard delayed deliveries at or beyond the cutoff.
6. Members resume work below the cutoff. A member on a cycle reports idle with a fresh `Publish` revision after it drains its queue.
7. Outside a cycle, the RTI sends `InputsClosed` after all direct upstream members stop.
   Within a cycle, the RTI checks the drain conditions below.
8. Each member drains admitted work and local deliveries. It seals its inputs once no more network values can arrive.
9. Each member sends `Stopped` after cleanup. The RTI rechecks downstream grants when a stopped member withdraws its last candidate.
10. The RTI acknowledges `Stopped` after all members finish with no outstanding deliveries.

### Feedback during shutdown

A cycle cannot wait for each peer to stop first.
The RTI accepts idle evidence only after `CommitStop` and only when the member has no outstanding deliveries.
A new payload or finite publication invalidates that evidence.
If a payload crosses an idle report, the receiver must report completion and then publish idle again.

The RTI checks the compiled upstream paths, including the return path to the reporting member.
Each upstream member must have stopped or supplied valid idle evidence for its cycle.
The RTI then sends `InputsClosed` to each eligible peer. Unrelated members do not participate in this check.

The membership-only constructor `CompiledRti::from_image` retains the existing terminal idle protocol.
Both modes use the same grant algorithm and ordered transport. An abort remains effective during both barriers.

## Participants, images, and transport

A Federate may contain multiple Enclaves. Each distributed Federate has one
persistent ordered connection to the central RTI. Payloads travel through that
RTI; same-Federate traffic remains local.

The canonical compiler validates the complete topology and emits an immutable
`RtiImage` with direct dependencies, transitive dependency delays, affected
members, and routes. The runtime does not accept a replacement raw topology or
recompute its analysis during admission.

A hosted connection binds a stable member name once and resolves it to the
image's `FederateIndex`. `Hello` verifies the shared `CoordinationIdentity` before
any execution. Subsequent `RtiRouteIndex` values belong to that admitted image;
they are not process-local Enclave route keys. Socket arrival order does not
establish membership.

[compiled/hosted/mod.rs](../boomerang_central_rti/src/compiled/hosted/mod.rs) implements
the canonical bounded frames described above and bounded queues. Generated members use Postcard for application payloads. The transport uses Tokio asynchronous socket I/O,
deadlines, cancellation, and task supervision. In-memory transport exercises the same
ordered interfaces for testing and reference execution only.

## Tags and delays

The portable `boomerang_federated` crate also owns `WireTag` and `WireDelay`.
`WireTag` orders `Never` before finite `{ offset_ns, microstep }` tags and
`Forever` after them. Executable events use finite nonnegative tags. Checked
conversions preserve sentinels and reject runtime or wire values outside the
representable domain.

Zero delay preserves both tag components. Positive delay adds to the offset and
resets the microstep to zero. Delay arithmetic is checked. Outbound adapters
apply the route delay once; payload requests carry the final destination tag.

## Requests and replies

`RtiRequest` is associated with its already-bound member connection:

| Request | Meaning and validation |
| --- | --- |
| `Ready` | Confirm initialization once after admission. |
| `RequestStop { delay_nanos }` | Request graceful shutdown with a logical delay after the common safe boundary. |
| `StopReady { floor }` | Freeze ordinary execution at a safe boundary. |
| `Stopped` | Confirm local cleanup after the decision. |
| `Hello { identity }` | Verify the compiled coordination identity once; all members must be admitted before execution. |
| `Publish { revision, next_event }` | Publish a reversible candidate. `Some(tag)` requests finite work after completed time; `None` means locally idle. Revisions cannot regress or change meaning at the same revision. |
| `Complete { tag }` | Report completed work within the granted horizon; completion cannot regress. Remove incoming in-transit tags through this tag. |
| `Payload { route, tag, payload }` | Submit an encoded value on an owned compiled source route within its grant and delay bounds. Reject completed, idle-authorized, or stopped destinations. |
| `ConfirmIdle { revision }` | Request a terminal fixed-point check for the matching local-idle publication. |
| `Stop` | Commit a stop only after global idle authority. |
| `Abort { message }` | Fail the session and preserve its failure diagnostic. |

`RtiReply` is delivered on the same ordered member stream:

| Reply | Meaning |
| --- | --- |
| `Start` | Release initialized participants. |
| `PrepareStop` | Request each local stop floor. |
| `CommitStop { tag }` | Select the common exclusive stop boundary. |
| `InputsClosed` | Upstream shutdown or a drained feedback cycle excludes further deliveries. |
| `Started` | All expected artifacts passed identity admission. |
| `Grant { revision, tag }` | Authorize execution through a safe horizon for the named publication. |
| `SuppressPublication { tag }` | Advise that NET reports through this tag are unnecessary, subject to already accepted grant authority. |
| `Payload { route, tag, payload }` | Deliver a value through the preflighted local inbound adapter. |
| `Idle { revision }` | Authorize global quiescence for this local-idle revision. |
| `Stopped` | Acknowledge this member's terminal stop. |
| `Failed { message }` | Report terminal session failure. |

## Definitive grants

NET and cumulative LTC reports are selective; local progress and completion remain eager.

Each member has a publication, completed and granted frontiers, lifecycle state,
and a sorted, preallocated collection of distinct incoming tags not yet covered by completion.
The compiler derives its capacity by summing the member's lowered Enclave event capacities
with checked arithmetic. The capacity is part of the coordination fingerprint. Multiple
payloads at one tag occupy one entry; cumulative completion retires all entries through
its tag. A new distinct tag at capacity fails the session before forwarding the payload.

The earliest possible upstream work is the minimum of its publication and earliest
in-transit tag. Before publication it is `Never`; a locally idle publication contributes
`Forever`, but incoming payloads still constrain it.

For a finite requested tag, `CompiledRti` computes two independent safe horizons:

1. The completion horizon is the minimum direct upstream completion shifted by its
   edge delay. A zero-delay bound includes that tag. A positive-delay bound uses its
   predecessor because later source microsteps collapse onto the same destination tag.
2. The earliest-input horizon is the predecessor of the minimum transitive upstream
   earliest-work bound shifted by its minimum cumulative delay.

The grant horizon is the maximum of these proofs and the member's retained grant.
An empty minimum is `Forever`. Completion can tighten a conservative earliest-input
bound when a NET report is stale. Authority never decreases. The RTI replies when the
horizon covers the request, including every new publication revision; for the same
revision it sends only a strictly extended horizon.

The runtime retains accepted authority and releases later covered candidates after
their revised publication crosses the local mailbox and backend publication fence.
It does not wait for another RTI grant for these candidates. A reply for an obsolete
revision cannot release work; a current-revision extension can release waiting sibling
Enclaves. Grant conversion floors unsupported finite bounds conservatively, while event
conversion remains exact and finite authority never becomes `Forever`.

Accepted requests reconsider the sender and its compiler-projected affected members.
Completion clears in-transit bounds and may therefore extend a downstream horizon.
Topology analysis and zero-delay-cycle rejection remain compiler responsibilities.

## Selective progress reports

The Rust API uses descriptive message names while retaining the source algorithm's terminology:

| Rust message | Source algorithm term |
| --- | --- |
| `Publish` | Next Event Tag (NET) |
| `Complete` | Latest Tag Complete (LTC) |
| `SuppressPublication` | Downstream Next Event Tag (DNET) |

For each member, DNET is the minimum over its other transitive downstream members of
`subtract_delay(earliest_work, minimum_path_delay)`. Zero delay preserves the tag. A positive
delay maps a finite `(t, microstep)` to `(t - delay, u64::MAX)`; a negative result is `Never`.
`Never` and `Forever` remain explicit sentinels. Self paths are excluded, and zero-delay
cycles are rejected during compilation. The RTI sends a changed bound when it can suppress
reports or when tightening revokes previous advice. Tightenings also reach idle members: a member may wake using earlier advice,
including a DNET still in flight when it published no future event. Increases are sent
only when useful for a finite NET.

The client initially uses `Never`. It suppresses a finite NET only when both DNET and the
runtime's accepted grant horizon cover the candidate. It retains the latest skipped tag and
revision, and submits that NET when DNET tightens below it. Payload submission tightens the
local DNET to the destination tag under the same lock used for the suppression decision.
No-future publications and lifecycle reports are always sent. Grants retain their original
wire revision: stale replies are still rejected, and the first candidate outside accepted
authority requires a fresh NET even when DNET would otherwise allow suppression.

A network boundary marks its existing scheduled event. Processing that event, including its
resulting output, creates a cumulative completion obligation; decoding and queueing it does
not. Same-tag merges preserve the marker, including inputs with no active reaction. Local
routes do not set it. The Federate's existing completion fence waits for every Enclave before
confirming a frontier. A constant-space range retains processed-input obligations when an
Enclave runs ahead; intermediate frontiers can conservatively produce an extra LTC until the
range is covered. No second incoming-event queue is maintained. A sent LTC discards any
skipped NET at or before its completed tag, preventing delayed DNET advice from restoring a
completed publication.

## Ordered payload admission

A source submits payloads before its completion report. The RTI returns payload
deliveries before grants made possible by the same transition. Ordered transport
preserves that order, and the hosted member decodes and admits each payload
before exposing a later grant to the Federate coordinator.

```mermaid
sequenceDiagram
    participant S as Source Federate
    participant R as Compiled RTI
    participant C as Target client
    participant T as Target scheduler
    S->>R: Payload(route, final tag, bytes)
    R->>C: Payload(route, final tag, bytes)
    C->>T: decode and admit at final tag
    S->>R: Complete(source tag)
    R->>C: Grant(revision, safe horizon)
    C->>T: grant acquisition
    T->>R: Complete(target tag), through client
```

There is no per-payload receipt frame. Multiple values at one tag are admitted
in stream order before a following grant; completion clears the RTI's tag entry.
A routing, decode, or admission error makes the client terminal. It cannot skip
the failed payload and consume a queued grant. A payload at or before destination
completion, or after destination idle authority or stop, fails the session.

## Quiescence and failure

For membership-only clients, local idle is reversible. `Publish { next_event: None, .. }` leaves the member
wakeable for incoming work. `ConfirmIdle` must name its current idle revision.
Only when every member has a matching idle confirmation and every in-transit
set is empty does the RTI emit `Idle`. The runtime rechecks its local fixed point
before committing `Stop`; the RTI replies `Stopped` to that member.

Invalid admission, route or tag use, lifecycle transitions, transport failure,
and explicit `Abort` terminate coordination. `CompiledRti::handle` retains the
first failure and returns `Failed` on subsequent requests. All members of one hosted session share a fail-stop domain.
A receiver that exhausts its payload pool aborts the session. Local cleanup alone cannot establish a successful global shutdown.
A membership-only client
without global idle authority aborts during cleanup instead of reporting a
successful normal stop.

## Scope and tests

The current backend supports static membership, logical-tag coordination,
centralized payload routing, and fail-stop recovery. It does not implement
reconnection, dynamic membership, distributed wall-clock synchronization,
provisional grants, absence negotiation, direct peer routing, or constructive
zero-delay distributed cycles. Future protocols must preserve the compiled
boundary and coordination contracts.

The deterministic regression suites cover transitive blocking, in-transit
clearance, positive-delay cycles, revision validation, ordered multiple-payload
admission, and terminal decode failure before a queued grant:

- [RTI state tests](../boomerang_central_rti/src/compiled/state/tests.rs)
- [Member admission tests](../tests/deployment/tests/distributed/ordered.rs)
- [Shared RTI conformance vectors](../boomerang_central_rti/tests/conformance.rs)
- [Generated receiver and controlled peer tests](../tests/deployment/tests/distributed.rs)
- [Hosted transport tests](../boomerang_central_rti/src/compiled/hosted/tests.rs)
- [Pure wire primitive tests](../boomerang_federated/src/protocol.rs)

```sh
cargo test -p boomerang_central_rti --offline
cargo test -p boomerang_federated --offline
cargo test -p deployment-tests --offline
```

## Binary compatibility checks for issue #96

The RTI frame starts with a body length. The first body field contains flags.
The RTI protocol has no magic field. MCAP magic belongs to the recording container.

- `boomerang_federated/src/wire/tests.rs` checks handshake identity, versions, record kinds, lengths, flags and malformed frames.
- `wire/payload.rs` checks canonical payloads and the 65,535-byte transport limit.
- `actual_hosted_server_echoes_exact_canonical_preflight` checks the hosted handshake direction.
- `boomerang_codec/tests/contracts.rs` compares portable and hosted bytes in both decode directions.
  The hosted codec has independent size limits. It adds no transport framing.

These checks cover the binary boundary. Legacy JSON remains separate.
