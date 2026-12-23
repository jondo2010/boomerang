# Introduction

Imagine a wheel sensor that sends a speed estimate to a controller every 250 milliseconds.
Which value does the controller read if a second sensor updates at the same instant?
Does the answer change when you put the sensors on different cores?

In Boomerang you write **reactors** in Rust.
Each reactor owns state and defines methods called **reactions**.
A reaction runs when a trigger, such as a timer or an input, is present.
You connect reactors through typed ports.
The compiler uses those connections to determine which reactions must run first.

Boomerang gives each event a **tag**.
The tag identifies a logical instant, independent of how long the computer takes to execute a reaction.
Two reactions can share a tag even when one produces the input for the other.
The [logical time chapter](logical-time.md) shows when an event needs a new tag.

## How to use this book

You need a working knowledge of Rust structs, traits, borrowing and `Result`.
Run the commands from the root of a Boomerang checkout with its Rust toolchain installed.
The examples use the workspace versions of the crates.

Start with [your first application](quickstart.md).
You will follow five integers from a periodic source to a receiver.
Later you will [move the receiver to another process](static-federation.md) without changing either reactor.
Compare the values and tags in both runs.
The order of unrelated log messages can vary.

Physical input introduces another variable.
Two runs of a game can receive the same key at different times.
The [external input chapter](external-inputs.md) explains how the scheduler admits those events.
See [project goals and status](project-goals.md) for the limits of each execution environment.

## Origins

Boomerang implements the reactor model described in
[Reactors: A Deterministic Model for Composable Reactive Systems](https://ptolemy.berkeley.edu/publications/papers/19/LohstrohEtAl_Reactors_DAC_2019.pdf).
It began as a Rust port of the [Lingua Franca](https://github.com/lf-lang/lingua-franca) discrete-event scheduler.
Boomerang uses Rust types and macros for behavior and composition.
