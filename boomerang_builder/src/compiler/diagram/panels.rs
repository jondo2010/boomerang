//! Keep long feedback paths out of reaction bodies by repeating named endpoints.

use super::{
    child,
    layout::{chevron, document},
    local, quote, Diagram, Link, Scope,
};
use std::collections::BTreeMap;

/// Resolve an absolute endpoint to its containing frame and its alias.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('.').unwrap_or(("", path))
}

/// A reaction and its input or effect references.
type Dependencies<'a> = BTreeMap<String, Vec<(String, bool, &'a Link)>>;
/// Source, destination and connection style for a wiring row.
type Wire<'a> = (String, String, &'a Link);

impl Diagram {
    /// Use panels when several root components feed back through a composite.
    /// Retain the specialized bank rendering for channel matrices and bundles.
    pub(super) fn needs_panels(&self) -> bool {
        let root = &self.scopes[""];
        root.children.len() >= 3
            && root
                .edges
                .iter()
                .any(|(a, b)| root.edges.contains(&(b.clone(), a.clone())))
            && self
                .scopes
                .values()
                .all(|s| s.loops.is_empty() && s.tables.is_empty() && !s.folded)
    }

    /// Preserve hierarchy in panel captions even when a child appears on its own.
    fn caption(&self, path: &str) -> String {
        let mut parts = Vec::new();
        let mut at = path;
        while !at.is_empty() {
            parts.push(self.scopes[at].title.as_str());
            at = split(at).0;
        }
        parts.reverse();
        parts.join(" / ")
    }

    /// Index each reaction dependency by its reaction, including cross-mode dependencies.
    pub(super) fn panels(&self, app: &str, separate: bool) -> super::LiniDiagram {
        let mut out = Vec::new();
        let mut deps = BTreeMap::<String, Vec<_>>::new();
        let mut wiring = BTreeMap::<_, Vec<_>>::new();
        for (path, s) in &self.scopes {
            for link in &s.links {
                let endpoint = |id: &str| child(path, id.split(':').next().unwrap());
                let a = endpoint(&link.from);
                let b = endpoint(&link.to);
                if local(&a).starts_with('f') {
                    deps.entry(a).or_default().push((b, true, link));
                } else if local(&b).starts_with('f') {
                    deps.entry(b).or_default().push((a, false, link));
                } else {
                    wiring.entry(path).or_default().push((a, b, link));
                }
            }
        }
        out.push("|column| {gap: 24;} [".into());
        out.push(format!(
            "{} {{font-size: 22; font-weight: bold;}}",
            quote(app)
        ));
        let has_wiring = !wiring.is_empty();
        if has_wiring {
            out.push("|grid| {columns: repeat(2); gap: 26;} [".into());
        }
        for (i, (path, edges)) in wiring.into_iter().enumerate() {
            let title = if path.is_empty() {
                "Application wiring".to_string()
            } else {
                format!("Inside {}", self.caption(path))
            };
            out.push(format!(
                "|reactor#w{i}| {{padding: 50 22 22 22;}} [\n|name| {}\n|column| {{gap: 9;}} [",
                quote(&title)
            ));
            self.wire_rows(&edges, &mut out);
            out.push("]\n]".into());
        }
        if has_wiring {
            out.push("]".into());
        }
        for (path, s) in &self.scopes {
            for (from, to, summary) in &s.loops {
                let source = self.port_caption(&child(path, from));
                let sink = self.port_caption(&child(path, to));
                out.push(format!(
                    "|small| {}",
                    quote(&format!("{source} → {sink}   ·   {summary}"))
                ));
            }
            out.extend(s.tables.iter().cloned());
        }
        let details = self.details(&deps, separate, &mut out);
        out.push("]".into());
        super::LiniDiagram {
            main: document(out, "natural"),
            details,
        }
    }

    /// Qualify the port with its enclosing reactors and modes.
    fn port_caption(&self, endpoint: &str) -> String {
        let (owner, id) = split(endpoint);
        format!(
            "{}.{}",
            self.caption(owner),
            self.scopes[owner].port_name(id)
        )
    }

    /// Keep feedback and forward connections equally legible.
    fn wire_rows(&self, edges: &[Wire], out: &mut Vec<String>) {
        for (j, (a, b, e)) in edges.iter().enumerate() {
            out.push(format!("|row#pair{j}| {{gap: 64;}} ["));
            for (key, p) in [("source", a), ("sink", b)] {
                let text = self.port_caption(p);
                out.push(format!(
                    "|box#{key}| {} {{width: 206; padding: 6 12; font-size: 14; fill: --mist;}}",
                    quote(&text)
                ));
            }
            out.push(format!("source -> sink{}\n]", e.tail));
        }
    }

    /// Keep sibling modes together in a column next to the reactor detail.
    fn details(
        &self,
        deps: &Dependencies,
        separate: bool,
        out: &mut Vec<String>,
    ) -> BTreeMap<String, String> {
        let mut docs = BTreeMap::new();
        let mut panels = Vec::new();
        for (path, scope) in &self.scopes {
            if local(path).starts_with('m') {
                continue;
            }
            let mut group = Vec::new();
            if !scope.reactions.is_empty() {
                self.detail(path, deps, &mut group);
            }
            // Stop at a nested reactor. Its modes belong with its own reactions.
            let member = |id: &str| {
                id.strip_prefix(path)
                    .and_then(|s| s.strip_prefix('.'))
                    .is_some_and(|s| s.split('.').all(|k| k.starts_with('m')))
            };
            let mut modes = self
                .scopes
                .iter()
                .filter(|(id, s)| member(id) && !s.reactions.is_empty())
                .collect::<Vec<_>>();
            if !modes.is_empty() {
                modes.sort_by_key(|(_, s)| s.reactions.iter().map(|r| r.0).min());
                group.push("|column| {gap: 18;} [".into());
                for (id, _) in modes {
                    self.detail(id, deps, &mut group);
                }
                group.push("]".into());
            }
            if group.is_empty() {
                if !path.is_empty() && scope.children.is_empty() {
                    out.push(format!("|small| {}", quote(&self.caption(path))));
                }
                continue;
            }
            if separate {
                let alias = local(path).to_string();
                out.push(format!(
                    "|small| {}",
                    quote(&format!("{alias}   ·   {}", self.caption(path)))
                ));
                docs.insert(alias, document(group, "natural"));
            } else {
                panels.extend(group);
            }
        }
        if !panels.is_empty() {
            out.push("|grid| {columns: repeat(2); gap: 22;} [".into());
            out.extend(panels);
            out.push("]".into());
        }
        docs
    }

    /// A panel has one row per reaction, in declaration order.
    fn detail(&self, path: &str, deps: &Dependencies, out: &mut Vec<String>) {
        let s = &self.scopes[path];
        let i = local(path);
        let ty = if local(path).starts_with('m') {
            "mode"
        } else {
            "reactor"
        };
        out.push(format!(
            "|{ty}#detail{i}| {{padding: 48 22 22 22;}} [\n|name| {}\n|column| {{gap: 16;}} [",
            quote(&self.caption(path))
        ));
        let mut rows = s.reactions.iter().collect::<Vec<_>>();
        rows.sort();
        for (_, key, label) in rows {
            out.push(format!("|row#{key}| {{gap: 36;}} ["));
            let edges = deps
                .get(&child(path, key))
                .map(Vec::as_slice)
                .unwrap_or_default();
            self.dependency_row(label, edges, out);
            out.push("]".into());
        }
        out.push("]\n]".into());
    }

    /// Every row has its own Lini scope so repeated references stay distinct.
    fn dependency_row(&self, label: &str, edges: &[(String, bool, &Link)], out: &mut Vec<String>) {
        for output in [false, true] {
            if output {
                chevron("rx", label, out);
            }
            let side = if output { "effects" } else { "inputs" };
            out.push(format!("|column#{side}| {{gap: 8;}} ["));
            for (p, _, _) in edges.iter().filter(|e| e.1 == output) {
                let (owner, id) = split(p);
                out.push(self.scopes[owner].symbol(id));
            }
            out.push("]".into());
        }
        for (p, output, edge) in edges {
            let id = local(p);
            let (from, to) = if *output {
                ("rx".to_string(), format!("effects.{id}"))
            } else {
                (format!("inputs.{id}"), "rx".to_string())
            };
            out.push(format!("{from} {} {to}{}", edge.op, edge.tail));
        }
    }
}

impl Scope {
    /// Find the authored name for a structural endpoint.
    fn port_name(&self, id: &str) -> &str {
        &self.ports.iter().find(|p| p.1 == id).unwrap().3
    }

    /// Repeat a shared event or port beside each reaction that uses it.
    fn symbol(&self, id: &str) -> String {
        if let Some(action) = self.actions.iter().find(|a| a.key == id) {
            return action.shape.clone();
        }
        format!(
            "|signal#{id}| {} {{padding: 6 10; font-size: 14;}}",
            quote(self.port_name(id))
        )
    }
}
