//! Show the execution policy and the first few rows of each schedule table.

use boomerang::{
    builder::compiler::{
        ActionKind, ConnectionSemantics, RequiredBinding, SignedDuration, StablePath,
        StablePathSegment,
    },
    runtime::Pacing,
    CompiledApplication, RunOptions,
};
use humantime::format_duration;
use std::fmt::{self, Write};

/// A display adapter keeps the CLI format separate from the compiler's diagnostic types.
pub(super) struct Summary<'a>(pub &'a CompiledApplication, pub &'a RunOptions);

/// Show bank indices as subscripts on the resource that owns them.
struct Resource<'a>(&'a StablePath);

impl fmt::Display for Resource<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, segment) in self.0.segments().iter().enumerate() {
            match segment {
                StablePathSegment::Name(name) => {
                    if index != 0 {
                        f.write_char('/')?;
                    }
                    f.write_str(name)?;
                }
                StablePathSegment::BankIndex(i) => write!(f, "[{i}]")?,
                StablePathSegment::GeneratedOrdinal(i) => write!(f, "#{i}")?,
            }
        }
        Ok(())
    }
}

/// Limit each section independently so a large port bank cannot hide the schedule.
fn section<T>(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    mut rows: impl Iterator<Item = T>,
    render: impl Fn(&mut fmt::Formatter<'_>, T) -> fmt::Result,
) -> fmt::Result {
    const LIMIT: usize = 6;
    for (i, row) in rows.by_ref().take(LIMIT).enumerate() {
        if i == 0 {
            writeln!(f, "{name}")?;
        }
        f.write_str("  ")?;
        render(f, row)?;
        f.write_char('\n')?;
    }
    let remaining = rows.count();
    if remaining > 0 {
        writeln!(f, "  … {remaining} more")?;
    }
    Ok(())
}

impl fmt::Display for Summary<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(app, options) = self;
        let graph = app.topology();
        let (image, schedule) = app.program().parts();
        let pacing = match options.pacing {
            Pacing::Logical => "fast-forward",
            Pacing::Native => "native",
        };
        write!(f, "{}  |  {pacing}  |  ", graph.application_id())?;
        if let Some(timeout) = options.timeout {
            writeln!(f, "timeout {}", format_duration(timeout))?;
        } else {
            writeln!(f, "no timeout")?;
        }
        writeln!(
            f,
            "Reactors {}  Ports {}  Connections {}  Reactions {}  Callback slots {}",
            graph.reactors().count(),
            graph.ports().count(),
            graph.connections().count(),
            image.reactions().len(),
            schedule.capacities.active_invocations
        )?;
        let timers = graph
            .actions()
            .filter_map(|(id, action)| match action.kind() {
                ActionKind::Timer { offset, period } => Some((id, offset, period)),
                _ => None,
            });
        section(f, "Timers", timers, |f, (id, offset, period)| {
            write!(
                f,
                "{}  at {}",
                Resource(id.path()),
                duration(offset.unwrap_or_default())
            )?;
            if let Some(period) = period {
                write!(f, ", every {}", duration(period))?;
            }
            Ok(())
        })?;
        let (_, order) = schedule.reaction_ranks(image);
        section(
            f,
            "Reactions by dispatch rank",
            order.into_iter(),
            |f, key| {
                let row = &image.reactions()[key];
                write!(f, "level {}  ", row.dependency_level())?;
                match image.required_bindings().get(row.binding()) {
                    Some(RequiredBinding::Reaction {
                        component,
                        reaction,
                        ..
                    }) => {
                        let component = Resource(component.path());
                        let path = reaction.path();
                        match path.segments().last() {
                            Some(StablePathSegment::Name(method)) => {
                                write!(f, "{component}.{method}")
                            }
                            _ => write!(f, "{component}/{path}"),
                        }
                    }
                    _ => write!(f, "reaction {}", key.as_u32()),
                }
            },
        )?;
        section(f, "Connections", graph.connections(), |f, (_, edge)| {
            write!(
                f,
                "{} -> {}",
                Resource(edge.source().path()),
                Resource(edge.target().path())
            )?;
            let delay = match edge.semantics() {
                ConnectionSemantics::Logical { after } => after,
                ConnectionSemantics::Physical { after } => {
                    f.write_str("  physical")?;
                    after
                }
            };
            if let Some(delay) = delay {
                write!(f, "  after {}", duration(delay))?;
            }
            Ok(())
        })
    }
}

/// Validated timers and connection delays are nonnegative.
fn duration(value: SignedDuration) -> impl fmt::Display {
    format_duration(value.unsigned_abs())
}
