# Vision tracker input generator

Write a standalone MCAP input scenario from the workspace root.

```sh
cargo run -p vision-tracker-scenario -- --output scenario.mcap
```

The file contains synthetic RGB frames and keyboard commands with a four-second logical horizon.
The generator runs no reactors. The tracker accepts camera recordings for replay.
