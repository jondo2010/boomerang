# Open federation work

The [central RTI protocol](federated-protocol.md) defines the current static profile.
The following proposals need separate implementation and validation.
They have no implied delivery order.

| Proposal | Evidence needed before support |
| --- | --- |
| Constructive zero-delay cycles | Prove that the component can resolve every dependency. Bound absence tracking and provisional grants. Reject unresolved cycles. |
| Membership changes and recovery | Define the effective tag for each change. Reject stale messages from earlier incarnations. Test reset, bounded state transfer and failover under injected faults. |
| Heterogeneous targets | Run separately built controller and device images over a bounded transport. Check resource limits, backpressure, incompatible peers and link loss on hardware. |
| Physical time and mixed criticality | Define clock conversion and interference assumptions. Validate execution, memory, arrival and transport bounds before making latency claims. |
| Secure deployment | Specify the trust boundary, platform credentials and failure behavior. Verify that unauthenticated peers cannot participate. |
| Alternative routing | Compare direct or hierarchical delivery with the central reference. Preserve ordered admission, authority and bounded in-flight accounting. |
| Boundary replay | Preserve endpoint identity, direction, schema, full tag and order. Validate feedback against recorded inputs before substituting a participant. |

The [cosimulation plan](scheduler-s6-recovery.md) covers clock control and input progress.
Distributed cosimulation requires additional coordination evidence.
