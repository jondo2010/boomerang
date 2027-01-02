# Boomerang MCAP storage

Use `Recording::persistent().capture(&stream).write_to(Mcap::create(path)?)` to stream an execution.
The writer uses native message indexes and a 16 MiB rollover target.
Chunks are uncompressed by default. Select `Mcap::create(path)?.compression(Compression::Zstd)` for Zstandard level 3.
The writer buffers one decoded chunk and its compressed candidate. It keeps the raw chunk when compression does not save space.
Reader scratch space includes the encoded and decoded chunk. Each has a 128 MiB limit.
A chunk can exceed the target by one message. The writer also rolls over when the active index fills.
The index reservation defaults to 16 MiB. Change it with `Mcap::create(path)?.index_bytes(bytes)`.
The active message index uses up to 1 MiB. Channel metadata and the encoded directory share the remaining reservation.
Each directory record uses 73 bytes plus 10 bytes per active channel. Zstandard adds four bytes per compressed chunk. Finalization writes these bytes directly.
A full directory fails recording immediately. The separate capture queue cannot free directory capacity.
`RecordingReport::peak_index_bytes` reports the reserved capacity.
Use `file_bytes(limit)` to cap the final extent and `free_space_floor(bytes)` to monitor the destination volume.
The free-space probe cannot reserve space against other programs.
The writer requests graceful shutdown before the reserve runs out. Every write still enforces the cap.
The runner publishes the complete file by atomic replacement. A failed recording preserves the previous destination.

Use `Mcap::write(path, &bundle)` after a persistent recording seals.
Export validates persistent bindings before it creates or truncates the destination.
An I/O failure can leave a partial file. Discard the file if export fails.

The first attachment contains the manifest. Exactly one completion attachment ends the data section.

- `boomerang.profiles.v1` binds named channel selections to the resolved dependency graph.
- `boomerang.storage.v1` identifies an external storage stop and binds it to the manifest and graceful completion.
- `boomerang.completion.v1` records execution termination, its boundary and accepted shutdown requests.
- `boomerang.scenario.v1` records the exclusive horizon for authored input deliveries. A scenario cannot include publications or a parent digest.

Both completion formats include counts, horizons and digests for all selected streams, including silent streams.
The final attachment name selects the evidence format, even when both files contain only input deliveries.
Earlier readers reject scenarios.

All evidence attachments start with a 32-byte BLAKE3 digest of the canonical bytes that follow.
The attachment name supplies the BLAKE3 derivation context. These checks provide integrity without authentication.

`Reader::load_with_digest` returns the bundle and the BLAKE3 digest of the entire validated file.
The digest includes both magic sequences and the summary. Repacking that changes any byte changes file identity.
Use `RecordingBundle::with_parent` to identify the immediate source of a derived run.
The optional `boomerang.parent.blake3.v1` attachment follows the manifest and contains exactly 32 bytes after its integrity prefix.
`RecordingBundle::parent_digest` returns this digest. Replay requires no parent file.
Existing v1 files remain readable. Older M2 readers reject files with the additional attachment.

An execution can include one `boomerang.override.v1` attachment after the optional parent and before channels.
It stores the override schema and canonical Postcard value. Older readers reject this attachment.
Use `with_override` to supply the change. Use `recorded_override::<T>()` to check the schema and decode it.
Strict comparison still requires identical effective configurations. It ignores differences in provenance.

Each channel describes one observation, including silent observations.
The JSON schema describes the 33-byte logical header and the canonical Postcard payload.
Use the header for replay order. MCAP times and sequence numbers support navigation.
Export normalizes the epoch to zero, including after import from a nonzero epoch.
This preserves logical offsets and changes absolute index times.
M1 supplies no physical publication time. Each channel marks the fallback to log time.

Enable the facade feature `mcap` to use `boomerang::replay::Mcap`.
Call `Mcap::open(path)?.load::<Config>(&app)?` after declaration and before deployment compilation.
Validate the restored configuration against application rules before reactor initialization.

The reader accepts raw and Zstandard chunks in the v1 writer profile with an empty MCAP profile string.
It limits each record to 128 MiB and checks CRCs, attachment placement and summary declaration copies.
Inspection and eager loading read messages in file order without navigation indexes.
Replay validates each declared stream against the manifest and completion evidence.

## Indexed delivery replay

For a runtime-compiled application, declare replaceable producers with `Application::inputs`.
Use [the input runner](../boomerang_util/README.md#record-and-replay-declared-inputs) to validate the recording before device setup.
The runner checks accepted deliveries against the recording after shutdown.
Use the reader directly for custom deployment selection or buffer limits.

```rust,ignore
let recording = Mcap::open(path)?
    .buffer_bytes(64 * 1024 * 1024)
    .index_bytes(16 * 1024 * 1024)
    .stream::<Config>(app.topology())?;
let deployment = deployment.replay_from(&recording)?;
```

These limits show the defaults. Eager loading rejects streaming limits.
Use `configuration_is::<Config>()` to route by schema on the open file.
Use `stream_with` for application checks on borrowed values during validation.
Preflight checks all payloads, logical evidence, native message offsets and chunk indexes before initialization.
Prefetch checks the original chunk CRC and the separate index CRC on reread.
These checks detect accidental changes to local files. They do not authenticate files.

The directory reserves its limit less up to 2 MiB for index validation scratch.
Preflight holds up to two 128 MiB record buffers plus one decoded value and codec scratch.
Playback shares one chunk buffer across workers. Each selected nonempty stream uses one worker.
Each worker reserves the largest same-tag group and one lookahead occurrence, up to the stream length.
Extra slots share the remaining budget, up to 256 entries per channel.
The budget includes queued metadata and decoded values in flight at the maximum observed size for each stream.
Allow separate memory for thread stacks, configuration, allocator overhead, decoder scratch and application state.
Manifest schemas, channel declarations, their lookup maps and per-stream evidence scale with the declared channels.
These metadata costs apply to eager loading and streaming. They are separate from the native navigation budget.
The codec limits canonical payloads to 64 MiB. Decoding checks a canonical re-encoding.
Logical playback waits between scheduler turns. Native playback fails if a due delivery lacks its value or next wakeup.
Physical effects and inputs prevent full-system determinism. Only the selected deliveries retain exact logical tags and values.
Use an isolated input profile to verify indexed publications with bounded lookahead.

Use `Mcap::compare(reference, candidate)` to compare complete recordings without application declarations.
It returns `ComparisonOutcome::Equivalent` or `ComparisonOutcome::Diverged` for compatible evidence.
Invalid evidence or incompatible configurations and stream declarations return errors.
Compare two executions or two scenarios. A mixed pair returns an incompatibility error.
Scenarios must match through the same exclusive horizon. A horizon difference counts at the earlier horizon.
Comparison ignores parent identity and treats encoded payloads as opaque bytes.
The first pass retains stream summaries. If streams differ, a second pass retains their histories from both files.
Both second-pass file digests must match their first-pass values.
