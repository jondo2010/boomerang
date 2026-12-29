//! Static Lini diagrams derived from the validated application topology.

mod connections;
mod layout;
mod panels;
mod topology;

use super::{ApplicationTopology, PortDirection};
use std::collections::{BTreeMap, BTreeSet};

/// Static presentation of a compiled reactor graph.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LiniLayout {
    /// Use panels for feedback between multiple roots and expand smaller graphs.
    #[default]
    Auto,
    /// Nest the reactors and show connections in place.
    Expanded,
    /// Separate wiring and reaction rows in one document.
    Panels,
    /// Return an overview and independent documents for reactor details.
    Split,
}

/// Self-contained Lini sources. Each document embeds the shared stylesheet.
pub struct LiniDiagram {
    /// The requested diagram or the overview for split output.
    pub main: String,
    /// Extra documents keyed by generated reactor aliases in split mode.
    pub details: BTreeMap<String, String>,
}

/// Keep all diagram work outside the normal compile and run paths.
pub(super) fn render(topology: &ApplicationTopology, layout: LiniLayout) -> LiniDiagram {
    let diagram = Diagram::build(topology);
    let dense = diagram.needs_panels();
    match layout {
        LiniLayout::Split => diagram.panels(topology.application_id().as_str(), true),
        LiniLayout::Panels => diagram.panels(topology.application_id().as_str(), false),
        LiniLayout::Auto if dense => diagram.panels(topology.application_id().as_str(), false),
        _ => diagram.expanded(dense),
    }
}

/// Escape user text separately from the numeric identifiers used for links.
fn quote(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace(['\r', '\n'], "\\n")
    )
}

/// An event source with a measured or estimated horizontal footprint.
struct Symbol {
    /// Startup first, shutdown last, then source order within each class.
    order: (u8, u32),
    /// Earliest mode-local consumer in reactor declaration order.
    modal_row: Option<u32>,
    /// Numeric Lini identifier.
    key: String,
    /// Lini shape and label.
    shape: String,
    /// Space reserved when pinned next to a reaction.
    width: usize,
}

/// Relative paths let both renderers preserve the same directed relation.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Link {
    /// Start of the wire inside its enclosing scope.
    from: String,
    /// End of the wire inside its enclosing scope.
    to: String,
    /// Lini line pattern and direction.
    op: String,
    /// Optional timing label and style.
    tail: String,
}

/// One visible containment scope. Keys are absolute Lini paths.
#[derive(Default)]
struct Scope {
    /// Visible caption.
    title: String,
    /// Border and background for modes, reactors and banks.
    style: String,
    /// Multiple structurally equivalent reactors share this scope.
    folded: bool,
    /// Nested reactor and mode paths.
    children: Vec<String>,
    /// Boundary dots ordered by declaration.
    ports: Vec<(u32, String, PortDirection, String, bool)>,
    /// Action symbols aligned with their first consumers.
    actions: Vec<Symbol>,
    /// Reaction rows in declaration order.
    reactions: Vec<(u32, String, String)>,
    /// Links relative to this scope.
    links: BTreeSet<Link>,
    /// Directed sibling relationships for column placement.
    edges: BTreeSet<(String, String)>,
    /// Return paths around a folded bank.
    loops: Vec<(String, String, String)>,
    /// Optional channel maps.
    tables: Vec<String>,
}

/// Index drawing scopes separately from the source identities.
#[derive(Default)]
struct Diagram {
    /// The empty path is the outer canvas.
    scopes: BTreeMap<String, Scope>,
}

/// Append an identifier without introducing a leading separator at the root.
fn child(parent: &str, id: &str) -> String {
    if parent.is_empty() {
        id.to_owned()
    } else {
        format!("{parent}.{id}")
    }
}

/// Omit the scope prefix when writing local Lini statements.
fn local(path: &str) -> &str {
    path.rsplit('.').next().unwrap()
}

impl Diagram {
    /// Allocate one stable numeric alias per visible group.
    fn add(&mut self, parent: &str, prefix: &str, title: String, style: &str) -> String {
        let path = child(parent, &format!("{prefix}{}", self.scopes.len()));
        self.scopes
            .get_mut(parent)
            .unwrap()
            .children
            .push(path.clone());
        self.scopes.insert(
            path.clone(),
            Scope {
                title,
                style: style.into(),
                ..Scope::default()
            },
        );
        path
    }

    /// Place every link inside the smallest group that sees both endpoints.
    fn endpoints<'a>(&mut self, from: &'a str, to: &'a str) -> (&mut Scope, &'a str, &'a str) {
        let offset = from
            .split('.')
            .take(from.matches('.').count().min(to.matches('.').count()))
            .zip(to.split('.'))
            .take_while(|(a, b)| a == b)
            .map(|(s, _)| s.len() + 1)
            .sum::<usize>();
        let scope = self
            .scopes
            .get_mut(&from[..offset.saturating_sub(1)])
            .unwrap();
        (scope, &from[offset..], &to[offset..])
    }

    /// Natural routing uses the boundary triangles for direction.
    fn link(&mut self, from: &str, to: &str, op: &str, tail: &str) {
        let (scope, a, b) = self.endpoints(from, to);
        scope.links.insert(Link {
            from: a.into(),
            to: b.into(),
            op: op.into(),
            tail: tail.into(),
        });
        scope.edges.insert((
            a.split('.').next().unwrap().into(),
            b.split('.').next().unwrap().into(),
        ));
    }
}
