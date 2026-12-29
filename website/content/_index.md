+++
title = "Same inputs. Same result."

[[extra.targets]]
name = "simulation"
alt = "A simulated wheel model feeds speed back to the motor controller."
title = "Co-simulation"
text = "Let a simulator advance logical time. Feed simulated wheel speeds to the controller and return torque commands to the model."

[[extra.targets]]
name = "embedded"
alt = "One microcontroller runs the speed, motor and drive reactors."
title = "Constrained systems"
text = "Generate a fixed schedule for a microcontroller. The scheduler can run without a heap allocator or the Rust standard library."

[[extra.targets]]
name = "heterogeneous"
alt = "A host CPU sends speed readings to a separate motor processor that runs the controller and drive."
title = "Heterogeneous compute"
text = "Use static deployment to assign each reactor to a processor before startup. Keep control near the motor while the host processes sensor data."
+++

Some computations run every millisecond. Others run when something happens.
Boomerang combines both in Rust, giving you precise control over when computations run and which data they observe.
