//! Classify channel groups without losing individual endpoint indices.
use super::{local, quote, topology::name, Diagram};
use crate::compiler::{ApplicationTopology, Connection, ConnectionSemantics, Port, PortId};
use std::collections::{BTreeMap, BTreeSet};

impl Diagram {
    /// Recognize exact lane pairs and complete broadcasts before collapsing edges.
    pub(super) fn connections(
        &mut self,
        t: &ApplicationTopology,
        ports: &BTreeMap<&PortId, String>,
    ) {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (_, c) in t.connections() {
            let label = match c.semantics() {
                ConnectionSemantics::Logical { after } => {
                    after.map(|d| format!("after {d}")).unwrap_or_default()
                }
                ConnectionSemantics::Physical { after } => after
                    .map(|d| format!("physical after {d}"))
                    .unwrap_or_else(|| "physical".into()),
            };
            groups
                .entry((&ports[c.source()], &ports[c.target()], label))
                .or_default()
                .push(c);
        }
        for ((a, b, label), edges) in groups {
            self.bundle(t, a, b, label, &edges);
        }
    }

    /// Use a compact loop only when every receiver sees every source.
    fn bundle(
        &mut self,
        t: &ApplicationTopology,
        a: &str,
        b: &str,
        mut label: String,
        edges: &[&Connection],
    ) {
        let first = t.port(edges[0].source()).unwrap();
        let last = t.port(edges[0].target()).unwrap();
        if let Some((width, cells)) = broadcast(t, a, b, edges, first, last) {
            let node = a.rsplit_once('.').unwrap().0;
            let parent = node.rsplit_once('.').map_or("", |x| x.0);
            let s = self.scopes.get_mut(parent).unwrap();
            let node = local(node);
            s.loops.push((
                format!("{node}.{}", local(a)),
                format!("{node}.{}", local(b)),
                format!("All to all   ·   {} connections  {label}", edges.len()),
            ));
            if width <= 8 {
                s.tables.push(matrix(
                    &name(first.reactor().path()),
                    &name(last.id().path()),
                    width,
                    &cells,
                ));
            }
            return;
        }
        let bundled = edges.len() > 1 || first.bank().is_some() || last.bank().is_some();
        let indexed = bundled
            || t.reactor(first.reactor()).unwrap().bank().is_some()
            || t.reactor(last.reactor()).unwrap().bank().is_some();
        if indexed && !parallel_lanes(t, edges) {
            // Preserve the exact mapping for partial and permuted bundles.
            let pairs = edges
                .iter()
                .map(|e| format!("{} -> {}", e.source(), e.target()))
                .collect::<Vec<_>>()
                .join("\n");
            let (scope, _, _) = self.endpoints(a, b);
            scope
                .tables
                .push(format!("|box| {} {{font-size: 12;}}", quote(&pairs)));
            label += &format!(" {} links", edges.len());
        }
        let mut tail = String::new();
        if !label.is_empty() {
            tail += &format!(" {}", quote(&label));
        }
        if bundled {
            tail += " .bus";
        }
        self.link(a, b, "-", &tail);
    }
}

/// Consecutive lanes pair the same index exactly once across a complete family.
fn parallel_lanes(t: &ApplicationTopology, edges: &[&Connection]) -> bool {
    let index = |id: &PortId| {
        let p = t.port(id).unwrap();
        // A single lane index cannot describe a multiport on a bank member.
        p.bank().xor(t.reactor(p.reactor()).unwrap().bank())
    };
    let mut indices = BTreeSet::new();
    edges.iter().all(|c| {
        let Some(src) = index(c.source()) else {
            return false;
        };
        Some(src) == index(c.target())
            && src.total() as usize == edges.len()
            && indices.insert(src.index())
    })
}

/// Source member for each pair of receiver and input channel.
type Cells = BTreeMap<(u32, u32), u32>;

/// A scalar output broadcasts to its own channel in every member of the bank.
fn broadcast(
    t: &ApplicationTopology,
    a: &str,
    b: &str,
    edges: &[&Connection],
    first: &Port,
    last: &Port,
) -> Option<(u32, Cells)> {
    let bank = |p: &Port| t.reactor(p.reactor()).unwrap().bank();
    let width = bank(first)?.total();
    if a.rsplit_once('.')?.0 != b.rsplit_once('.')?.0
        || first.bank().is_some()
        || last.bank()?.total() != width
        || edges.len() as u64 != u64::from(width).pow(2)
    {
        return None;
    }
    let mut cells = Cells::new();
    for edge in edges {
        let src = bank(t.port(edge.source())?)?.index();
        let dst = t.port(edge.target())?;
        let col = dst.bank()?.index();
        if src != col {
            return None;
        }
        cells.insert((bank(dst)?.index(), col), src);
    }
    (cells.len() == edges.len()).then_some((width, cells))
}

/// The source index comes from each actual connection, including self-deliveries.
fn matrix(node: &str, input: &str, width: u32, cells: &Cells) -> String {
    let mut lines = vec![
        "|reactor| {padding: 52 22 22 22;} [".to_string(),
        "|name| \"Channel mapping\"".into(),
        "|column| {gap: 16;} [".into(),
        "|small| \"Each cell shows the source node index.\"".into(),
        format!("|grid| {{columns: auto, repeat({width}); gap: 8; font-size: 14;}} ["),
        "\"Receiver\"".into(),
    ];
    for i in 0..width {
        lines.push(quote(&format!("{input}[{i}]")));
    }
    for row in 0..width {
        lines.push(quote(&format!("{node}[{row}]")));
        for col in 0..width {
            let src = cells[&(row, col)];
            lines.push(format!(
                "|slot| \"{src}\"{}",
                if src == row { " .self" } else { "" }
            ));
        }
    }
    lines.push("]\n|small| \"Dark cells mark self-connections.\"\n]\n]".into());
    lines.join("\n")
}
