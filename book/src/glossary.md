# Glossary

## Action

A typed event that can trigger a reaction.
A logical action schedules work relative to an invocation tag.
A physical action can also receive [external input](external-inputs.md).

## Application

A reusable declaration of component roles, default implementations and connections.
See [application build, deployment, and execution](application-lifecycle.md).

## Binding

Code that connects a compiled operation to a Rust implementation.
For a reaction, the binding selects the instance, supplies the arguments and invokes the callback.

## Boundary

A connection between scheduling partitions.
A local boundary can transfer a reference to a retained value.
A connection between Federates needs a transport and a compatible payload encoding.

## Component

A named instance in a topology. Its root reactor can own child reactors.
Two components can use the same Rust type with different configurations and independent state.

## Connection

A route from a typed output to a compatible input.
An immediate connection preserves the tag. A positive delay advances the offset.

## Deployment

A selection of components and implementations for an application.
A deployment can also specify which recorded inputs replace live inputs.

## Effect

An operation visible outside the application, such as a device write.
A [direct outcome](output-outcomes.md) reports the result of one such operation.

## Enclave

A group of reactors under one scheduler.
The local deployment example runs two Enclaves in a single process.

## Federate

A named participant in a deployment. Each Federate contains one or more Enclaves.
In the [distributed example](static-federation.md), the producer and consumer are separate Federates.

## History transition

A transition that resumes the destination mode's suspended logical work.
A timer with four milliseconds remaining still has four milliseconds remaining on reentry.

## Local time

Logical time accumulated while a mode scope is active.
Inactive intervals do not consume the remaining delay of a suspended logical action.

## Logical time

The time coordinate of the model.
A host can execute one second of logical work in less than a second with fast-forward.
See [logical time and microsteps](logical-time.md).

## Lowering

The compiler transforms a validated graph and placement into tables that the scheduler can execute.

## Microstep

The second part of a tag. It orders successive events at the same offset.
Scheduling a logical action with zero total delay advances the microstep.

## Mode

One member of a group of alternatives.
Only one sibling mode is active at a time within an active parent.
See [modal reactors](modal-reactors.md).

## Mode scope

The part of a reactor controlled by a mode.
A trigger in an inactive scope cannot run its reaction.

## Placement

The assignment of reactors to Enclaves and Enclaves to Federates.
A local placement uses one Federate. A federated placement uses several.

## Port

A typed endpoint on a reactor. A value is present only at the tag where the port receives it.
An absent port differs from a port that carries zero.

## Reaction

A method that runs when a trigger is present and its dependencies permit execution.
The method signature describes the resources it can use.

## Reactor

A unit of behavior with state, resources and reactions.
The [source reactor](quickstart.md) stores the next integer between timer ticks.

## Reset transition

A transition that discards suspended work in the target scope and restarts its local schedule.
Use a reset reaction to change Rust state on entry.

## RTI

The runtime infrastructure that coordinates Federates.
The central RTI grants permission to advance and forwards payloads between members.

## Tag

A logical offset and a microstep, ordered in that sequence.
For example, `(1 s, 2)` follows `(1 s, 1)` and precedes `(2 s, 0)`.

## Timer

A source of reactions at an initial logical offset and, optionally, at a fixed period.

## Topology

The component instances and their connections.
Placement assigns the instances to Enclaves and Federates.
