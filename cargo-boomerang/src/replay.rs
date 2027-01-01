//! Standalone tools for validated Boomerang recordings.
use anyhow::Result;
use boomerang_mcap::{ComparisonOutcome, FileInspection, InspectionEnd, Mcap, StreamInfo, Tag};
use clap::Subcommand;
use serde::Serialize;
use std::{
    io::{self, Write},
    path::PathBuf,
};

/// Tools that work without a Cargo project or application declarations.
#[derive(Subcommand)]
pub(super) enum Command {
    /// Compare the logical evidence in two Boomerang MCAP recordings.
    Compare {
        /// Recording with the expected evidence.
        reference: PathBuf,
        /// Recording with the actual evidence.
        candidate: PathBuf,
    },
    /// Validate a recording and summarize its streams.
    Inspect {
        /// Recorded execution or authored scenario.
        file: PathBuf,
        /// List occurrences at this exact canonical port path.
        #[arg(long)]
        stream: Option<String>,
        /// Show contracts, schemas, digests and dependency relationships.
        #[arg(long)]
        verbose: bool,
        /// Write a structured report to standard output.
        #[arg(long)]
        json: bool,
    },
}

impl Command {
    /// Only a valid comparison with different evidence returns false.
    pub(super) fn run(self) -> Result<bool> {
        match self {
            Self::Compare {
                reference,
                candidate,
            } => match Mcap::compare(reference, candidate)? {
                ComparisonOutcome::Equivalent(summary) => {
                    println!("{summary}");
                    Ok(true)
                }
                ComparisonOutcome::Diverged(difference) => {
                    eprintln!("{difference}");
                    Ok(false)
                }
            },
            Self::Inspect {
                file,
                stream,
                verbose,
                json,
            } => {
                let inspected = Mcap::inspect(&file, stream.as_deref())?;
                let view = Report {
                    file: file.to_string_lossy().into_owned(),
                    data: &inspected,
                    filtered: stream.is_some(),
                    verbose,
                };
                let mut out = io::stdout().lock();
                if json {
                    view.write_json(&mut out)?;
                    writeln!(out)?;
                } else {
                    view.write_text(&mut out)?;
                }
                Ok(true)
            }
        }
    }
}

/// Keep failed inspection reports on stderr. Unrelated errors cannot certify gap absence.
pub(super) fn inspection_error(error: &anyhow::Error) -> serde_json::Value {
    use serde_json::json;
    let mut report = json!({"error": format!("{error:#}"), "integrity": "unverified"});
    if let Some(gaps) = error.downcast_ref::<boomerang_mcap::EvidenceGaps>() {
        report["gaps"] = gaps
            .0
            .iter()
            .map(|gap| {
                json!({
                    "path": gap.point.port().to_canonical_string(),
                    "role": if gap.is_delivery() { "delivery" } else { "publication" },
                    "kind": if gap.tag.is_some() { "ordinal" } else { "count" },
                    "tag": gap.tag.map(tag),
                    "expected": gap.expected,
                    "observed": gap.observed,
                    "missing": gap.expected.abs_diff(gap.observed),
                })
            })
            .collect();
    }
    report
}

/// A presentation of validated evidence with file-wide totals.
struct Report<'a> {
    /// Input path as supplied to the command.
    file: String,
    /// Full validated recording.
    data: &'a FileInspection,
    /// Show only streams with selected occurrence details.
    filtered: bool,
    /// Include wire identities and graph details.
    verbose: bool,
}

/// Stable lowercase digest representation.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}

/// Observation direction in the recording.
fn role(stream: &StreamInfo) -> &'static str {
    if stream.channel.delivery {
        "delivery"
    } else {
        "publication"
    }
}

/// Preserve nanosecond precision and distinguish events at the same offset.
fn tag(t: Tag) -> serde_json::Value {
    serde_json::json!({
        "seconds": t.offset().as_secs(),
        "nanoseconds": t.offset().subsec_nanos(),
        "microstep": t.microstep(),
    })
}

/// Serialize selected occurrences in order without building a second event list.
struct Events<'a>(&'a StreamInfo);

impl Serialize for Events<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let events = self.0.occurrences.iter().flatten().enumerate();
        serializer.collect_seq(events.map(|(sequence, e)| {
            serde_json::json!({
                "sequence": sequence,
                "tag": tag(e.tag),
                "ordinal": e.ordinal,
                "payload_bytes": e.bytes,
            })
        }))
    }
}

/// JSON stream summary with optional sequence details.
#[derive(Serialize)]
struct StreamView<'a> {
    /// Common summary and optional wire metadata.
    #[serde(flatten)]
    fields: serde_json::Value,
    /// Selected events, including an empty array for silence.
    #[serde(skip_serializing_if = "Option::is_none")]
    occurrences: Option<Events<'a>>,
}

/// JSON file metadata and stream views.
#[derive(Serialize)]
struct JsonReport<'a> {
    /// File-wide evidence.
    #[serde(flatten)]
    fields: serde_json::Value,
    /// Selected rows in manifest order.
    streams: Vec<StreamView<'a>>,
}

impl Report<'_> {
    /// Limit display only after validating all streams.
    fn streams(&self) -> impl Iterator<Item = &StreamInfo> {
        self.data
            .recording
            .streams
            .iter()
            .filter(|s| !self.filtered || s.occurrences.is_some())
    }

    /// Count all occurrences even when the display selects one port.
    fn count(&self) -> u64 {
        self.data.recording.streams.iter().map(|s| s.count).sum()
    }

    /// Output exact logical times and explicit nulls for missing ranges.
    fn write_json(&self, out: impl Write) -> Result<()> {
        use serde_json::json;
        let r = &self.data.recording;
        let p = &r.provenance;
        let (kind, end) = match r.end {
            InspectionEnd::Scenario(t) => ("scenario", json!({"exclusive_horizon":tag(t)})),
            InspectionEnd::Idle(t) => ("execution", json!({"termination":"idle","tag":tag(t)})),
            InspectionEnd::Graceful(t) => {
                ("execution", json!({"termination":"graceful","tag":tag(t)}))
            }
        };
        let mut fields = json!({
            "file": self.file,
            "bytes": self.data.bytes, "storage_stop": self.data.storage_stop.map(|reason| format!("{reason:?}")),
            "kind": kind,
            "end": end,
            "integrity": "verified",
            "gaps": [],
            "stream_count": r.streams.len(),
            "occurrence_count": self.count(),
            "provenance": {
                "build": p.build, "target": p.target, "platform": p.platform,
                "revision": p.revision, "topology": p.topology,
            },
            "parent_digest": r.parent.as_ref().map(|d| hex(d)),
            "has_override": r.override_schema.is_some(),
            "has_dependencies": r.dependencies.is_some(),
        });
        if self.verbose {
            fields["digest"] = json!(hex(&self.data.digest));
            fields["configuration_schema"] = json!(r.configuration_schema);
            fields["override_schema"] = json!(r.override_schema);
            fields["dependencies"] = r.dependencies.as_ref().map_or(
                serde_json::Value::Null,
                |graph| {
                    let links = graph.links.iter().map(|link| {
                        json!({
                            "publication": link.publication.to_string(),
                            "delivery": link.delivery.to_string(),
                            "delay": link.delay,
                        })
                    });
                    let relations = graph.relations.iter().map(|rel| {
                        json!({
                            "source": rel.source.to_string(),
                            "target": rel.target.to_string(),
                            "delays": rel.delays,
                        })
                    });
                    json!({
                        "application": graph.application.to_string(),
                        "roots": graph.roots.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        "links": links.collect::<Vec<_>>(),
                        "relations": relations.collect::<Vec<_>>(),
                    })
                },
            );
        }
        let streams = self
            .streams()
            .map(|s| {
                let c = &s.channel;
                let mut fields = json!({
                    "path": c.path, "role": role(s), "count": s.count,
                    "first": s.first.map(tag), "last": s.last.map(tag),
                });
                if self.verbose {
                    fields["contract"] = json!({"name": c.contract, "version": c.version});
                    fields["schema"] = json!({
                        "key": c.key, "id": c.schema.id, "encoding": c.schema.encoding,
                    });
                    fields["digest"] = json!(hex(&s.digest));
                }
                StreamView {
                    fields,
                    occurrences: s.occurrences.as_ref().map(|_| Events(s)),
                }
            })
            .collect();
        serde_json::to_writer(out, &JsonReport { fields, streams })?;
        Ok(())
    }

    /// Render the summary first, then any selected occurrence details.
    fn write_text(&self, mut out: impl Write) -> io::Result<()> {
        let r = &self.data.recording;
        let p = &r.provenance;
        writeln!(
            out,
            "Recording    {} ({} bytes)",
            self.file, self.data.bytes
        )?;
        if let Some(reason) = self.data.storage_stop {
            writeln!(out, "Storage stop {reason:?}")?;
        }
        match r.end {
            InspectionEnd::Scenario(t) => {
                writeln!(out, "Kind         scenario\nHorizon      {t} (exclusive)")?
            }
            InspectionEnd::Idle(t) => {
                writeln!(out, "Kind         execution\nTermination  idle at {t}")?
            }
            InspectionEnd::Graceful(t) => writeln!(
                out,
                "Kind         execution\nTermination  graceful shutdown at {t}"
            )?,
        }
        writeln!(
            out,
            "Streams      {}\nOccurrences  {}\nIntegrity    verified\nGaps         none",
            r.streams.len(),
            self.count()
        )?;
        writeln!(
            out,
            "Build        {} ({} on {})",
            p.build, p.target, p.platform
        )?;
        if let Some(rev) = &p.revision {
            writeln!(out, "Revision     {rev}")?;
        }
        if let Some(id) = &p.topology {
            writeln!(out, "Topology     {id}")?;
        }
        writeln!(
            out,
            "Dependencies {}",
            if r.dependencies.is_some() {
                "available"
            } else {
                "unavailable"
            }
        )?;
        if let Some(parent) = r.parent {
            writeln!(out, "Parent       {}", hex(&parent))?;
        }
        writeln!(
            out,
            "Override     {}",
            if r.override_schema.is_some() {
                "yes"
            } else {
                "no"
            }
        )?;
        if self.verbose {
            writeln!(
                out,
                "BLAKE3       {}\nConfig schema {}",
                hex(&self.data.digest),
                r.configuration_schema
            )?;
            if let Some(id) = r.override_schema {
                writeln!(out, "Override schema {id}")?;
            }
        }
        let width = self
            .streams()
            .map(|s| s.channel.path.len())
            .max()
            .unwrap_or(0)
            .max(6);
        writeln!(
            out,
            "\nROLE         {:width$} {:>8}  {:>18}  {:>18}",
            "STREAM", "COUNT", "FIRST", "LAST"
        )?;
        let time = |t: Option<Tag>| t.map_or_else(|| "-".into(), |v| v.to_string());
        for s in self.streams() {
            let c = &s.channel;
            writeln!(
                out,
                "{:<12} {:width$} {:>8}  {:>18}  {:>18}",
                role(s),
                c.path,
                s.count,
                time(s.first),
                time(s.last)
            )?;
            if self.verbose {
                writeln!(
                    out,
                    "  Contract {} v{}  Schema {} (id {}, encoding {})\n  BLAKE3 {}",
                    c.contract,
                    c.version,
                    c.key,
                    c.schema.id,
                    c.schema.encoding,
                    hex(&s.digest)
                )?;
            }
            if let Some(events) = &s.occurrences {
                writeln!(out, "  SEQUENCE  {:>18}  ORDINAL  PAYLOAD BYTES", "TAG")?;
                for (i, e) in events.iter().enumerate() {
                    writeln!(
                        out,
                        "  {i:>8}  {:>18}  {:>7}  {:>13}",
                        e.tag.to_string(),
                        e.ordinal,
                        e.bytes
                    )?;
                }
            }
        }
        if let (true, Some(graph)) = (self.verbose, &r.dependencies) {
            writeln!(out, "\nApplication  {}", graph.application)?;
            for root in &graph.roots {
                writeln!(out, "  Root {root}")?;
            }
            for link in &graph.links {
                let delay = link
                    .delay
                    .map_or_else(|| "same tag".into(), |d| format!("{d:?}"));
                writeln!(
                    out,
                    "  Link {} -> {} ({delay})",
                    link.publication, link.delivery
                )?;
            }
            for rel in &graph.relations {
                writeln!(
                    out,
                    "  Dependency {} -> {} (delays {:?})",
                    rel.source, rel.target, rel.delays
                )?;
            }
        }
        Ok(())
    }
}
