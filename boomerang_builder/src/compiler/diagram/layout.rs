//! Arrange siblings, reaction rows and boundary ports. Lini sizes and routes the result.
use super::{local, quote, Diagram, Scope, Symbol};
use crate::compiler::PortDirection;
use std::collections::{BTreeMap, BTreeSet};

/// Embed both styles so an exported diagram has no external dependencies.
pub(super) fn document(lines: Vec<String>, routing: &str) -> String {
    let body = lines.join("\n");
    let style = include_str!("reactors.style")
        .lines()
        .filter(|line| {
            let name = line.split_whitespace().next().unwrap_or("");
            !name.starts_with('.') || body.contains(name)
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "{{\n  routing: {routing};\n{}{style}\n}}\n{body}\n",
        include_str!("orbit.style")
    )
}

impl Diagram {
    /// Route feedback around the nested frames in dense expanded graphs.
    pub(super) fn expanded(&self, dense: bool) -> super::LiniDiagram {
        let mut lines = Vec::new();
        self.draw("", &mut lines);
        super::LiniDiagram {
            main: document(lines, if dense { "orthogonal" } else { "natural" }),
            details: BTreeMap::new(),
        }
    }

    /// Each frame owns the wires whose endpoints meet in that scope.
    fn draw(&self, path: &str, out: &mut Vec<String>) {
        let s = &self.scopes[path];
        let stacked = self.stack_modes(s);
        let mut reactions = s.reactions.iter().collect::<Vec<_>>();
        reactions.sort();
        let mut actions = s.actions.iter().collect::<Vec<_>>();
        actions.sort_by_key(|a| a.order);
        let mut lifecycle = Vec::new();
        if stacked {
            lifecycle = actions.extract_if(.., |a| a.order.0 != 1).collect();
            actions.sort_by_key(|a| a.modal_row.unwrap_or(u32::MAX));
        }
        let rows = s.pinned_rows(&actions, &reactions);
        if !path.is_empty() {
            s.open(path, stacked, rows.is_some(), out);
        }
        // Place a parent that feeds its children upstream of their input ports.
        let feeds_children = !stacked
            && s.links
                .iter()
                .any(|e| e.from.starts_with('f') && e.to.starts_with('r'));
        let independent = if feeds_children {
            Vec::new()
        } else {
            self.draw_children(s, stacked, out)
        };
        s.draw_actions(actions, rows, stacked, out);
        if stacked {
            out.push("|column| {gap: 36; padding: 16 0 0 0;} [".into());
            for a in lifecycle.iter().filter(|a| a.order.0 == 0) {
                out.push(a.shape.clone());
            }
        }
        draw_reactions(reactions, out);
        if feeds_children {
            self.draw_children(s, false, out);
        }
        if stacked {
            for a in lifecycle.iter().filter(|a| a.order.0 == 2) {
                out.push(a.shape.clone());
            }
            for p in independent {
                self.draw(p, out);
            }
            out.push("]".into());
        }
        s.draw_ports(out);
        s.draw_loops(out);
        out.extend(
            s.links
                .iter()
                .map(|e| format!("{} {} {}{}", e.from, e.op, e.to, e.tail)),
        );
        if !path.is_empty() {
            out.push("]".into());
        }
        if path.is_empty() {
            out.extend(s.tables.iter().cloned());
        }
    }

    /// Separate parent lifecycle symbols when several actions cross mode boundaries.
    fn stack_modes(&self, s: &Scope) -> bool {
        s.only_modes()
            && s.actions.iter().filter(|a| a.modal_row.is_some()).count() > 1
            && s.children
                .iter()
                .all(|p| self.scopes[p].children.is_empty())
    }

    /// Keep independent modes beside the parent reactions.
    fn draw_children<'a>(
        &'a self,
        s: &'a Scope,
        stacked: bool,
        out: &mut Vec<String>,
    ) -> Vec<&'a str> {
        let mut tables = Vec::new();
        let mut independent = Vec::new();
        for mut column in s.columns() {
            if stacked {
                column.sort_by_key(|p| self.scopes[*p].reactions.iter().map(|r| r.0).min());
                independent.extend(column.extract_if(.., |p| {
                    !s.edges.iter().any(|(a, b)| a == local(p) || b == local(p))
                }));
                if column.is_empty() {
                    continue;
                }
            }
            // Give a mode with a channel map its own column.
            if column.len() > 1 && column.iter().all(|p| local(p).starts_with('m')) {
                column.retain(|p| {
                    if self.scopes[*p].tables.is_empty() {
                        return true;
                    }
                    self.draw(p, out);
                    tables.extend(self.scopes[*p].tables.iter().cloned());
                    false
                });
            }
            out.push("|column| {gap: 26;} [".into());
            for p in column {
                self.draw(p, out);
                tables.extend(self.scopes[p].tables.iter().cloned());
            }
            out.append(&mut tables);
            out.push("]".into());
        }
        independent
    }
}

/// Size the reaction outline to its label.
pub(super) fn chevron(key: &str, text: &str, out: &mut Vec<String>) {
    let w = 102.max(text.chars().count() * 9 + 30);
    out.push(format!(
        "|block#{key}| {{width: {w}; height: 40; color: --card;}} ["
    ));
    out.push(format!("|poly| {{pin: center; layer: -1; points: 0 0, {end} 0, {w} 20, {end} 40, 0 40, 12 20; fill: --orbit; stroke: --orbit;}}",end=w-12));
    out.push(quote(text));
    out.push("]".into());
}

/// Preserve declaration order across modes.
fn draw_reactions(reactions: Vec<&(u32, String, String)>, out: &mut Vec<String>) {
    if !reactions.is_empty() {
        out.push("|column| {gap: 36;} [".into());
        for (_, key, text) in reactions {
            chevron(key, text, out);
        }
        out.push("]".into());
    }
}

impl Scope {
    /// A bank needs extra space inside the boundary for channel names.
    fn inset(&self) -> usize {
        if self.folded && self.reactions.len() > 1 {
            84
        } else {
            52
        }
    }

    /// Modes use narrower gaps than connected reactors.
    fn only_modes(&self) -> bool {
        !self.children.is_empty() && self.children.iter().all(|p| local(p).starts_with('m'))
    }

    /// Keep actions out of the routing path of unrelated inputs.
    fn pinned_rows<'a>(
        &self,
        actions: &[&'a Symbol],
        reactions: &[&(u32, String, String)],
    ) -> Option<BTreeMap<usize, &'a String>> {
        if !self.children.is_empty() || actions.is_empty() || reactions.len() < 2 {
            return None;
        }
        let mut rows = BTreeMap::new();
        for symbol in actions {
            if let Some(i) = reactions
                .iter()
                .position(|(_, r, _)| self.edges.contains(&(symbol.key.clone(), r.clone())))
            {
                rows.insert(i, &symbol.shape);
            }
        }
        (rows.len() == actions.len()).then_some(rows)
    }

    /// Reserve margins for ports, pinned actions and feedback lanes.
    fn padding(&self, pin: bool) -> String {
        let side = self.inset();
        let composite = !self.children.is_empty();
        if !self.loops.is_empty() {
            format!("64 108 {} 108", 64 + self.loops.len() * 52)
        } else if composite && self.ports.is_empty() {
            "54 28 28 28".into()
        } else if composite {
            "62 94 40 72".into()
        } else {
            let height = self
                .ports
                .iter()
                .filter(|p| p.2 == PortDirection::Input)
                .count();
            let rows = height.max(self.ports.len() - height);
            let extra = 38 * rows.saturating_sub(self.reactions.len().max(1));
            let left = if pin {
                side + 36
                    + self
                        .actions
                        .iter()
                        .map(|a| a.width)
                        .max()
                        .unwrap_or_default()
            } else {
                side
            };
            format!("{} {side} {} {left}", 52 + extra, 30 + extra)
        }
    }

    /// Open a named frame after its dimensions are known.
    fn open(&self, path: &str, stacked: bool, pin: bool, out: &mut Vec<String>) {
        let padding = self.padding(pin);
        let kind = if local(path).starts_with('m') {
            "mode"
        } else {
            "reactor"
        };
        let gap = if stacked {
            96
        } else if self.only_modes() {
            26
        } else if !self.children.is_empty() {
            100
        } else {
            38
        };

        let align = if stacked { "align: start; " } else { "" };
        out.push(format!(
            "|{kind}#{}| {{padding: {padding}; gap: {gap}; {align}{} }} [",
            local(path),
            self.style
        ));
        out.push(format!("|name| {}", quote(&self.title)));
    }

    /// Place event symbols in rows or in a separate column.
    fn draw_actions(
        &self,
        actions: Vec<&Symbol>,
        rows: Option<BTreeMap<usize, &String>>,
        stacked: bool,
        out: &mut Vec<String>,
    ) {
        let side = self.inset();
        if let Some(rows) = rows {
            for (row, shape) in rows {
                let y = 11 + 38 * (2 * row as i32 + 1 - self.reactions.len() as i32);
                out.push(format!(
                    "|block| {{pin: left; translate: {side} {y};}} [\n{shape}\n]"
                ));
            }
        } else if !actions.is_empty() {
            out.push(
                if stacked {
                    "|column| {gap: 92; padding: 64 0 0 0;} ["
                } else {
                    "|column| {gap: 36;} ["
                }
                .into(),
            );
            for symbol in actions {
                out.push(symbol.shape.clone());
            }
            out.push("]".into());
        }
    }

    /// Route the two ends of each return path through a dedicated margin.
    fn draw_loops(&self, out: &mut Vec<String>) {
        for (i, (a, b, label)) in self.loops.iter().enumerate() {
            let y = -((i as i32) * 52 + 56);
            for (side, x) in [("left", -100), ("right", 100)] {
                out.push(format!("|block#{side}{i}| {{pin: bottom; translate: {x} {y}; width: 0.1; height: 0.1;}}"));
            }
            out.push(format!("{a}:right - right{i}:right .bus\nright{i}:left - left{i}:right .bus\nleft{i}:left - {b}:left .bus"));
            out.push(format!(
                "|block| {} {{pin: bottom; translate: 0 {}; color: --orbit; font-size: 14;}}",
                quote(label),
                y + 25
            ));
        }
    }

    /// Longest path through the acyclic part. Break cycles in stable path order.
    fn columns(&self) -> Vec<Vec<&str>> {
        let mut todo = self
            .children
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let mut result = Vec::new();
        while let Some(&first) = todo.first() {
            let mut layer = todo
                .iter()
                .copied()
                .filter(|p| {
                    !self
                        .edges
                        .iter()
                        .any(|(a, b)| local(p) == b && todo.iter().any(|q| local(q) == a))
                })
                .collect::<Vec<_>>();
            if layer.is_empty() {
                layer.push(first);
            }
            for p in &layer {
                todo.remove(p);
            }
            result.push(layer);
        }
        result
    }

    /// Place single ports on the row of the first connected reaction.
    fn port_offset(&self, key: &str, index: i32, count: i32) -> i32 {
        let (center, step) = if self.children.is_empty() {
            (11, 38)
        } else {
            (22, 54)
        };
        if count != 1 {
            return center + (2 * index - count + 1) * step;
        }
        let position = self
            .reactions
            .iter()
            .filter(|(_, r, _)| {
                self.edges.contains(&(key.to_owned(), r.clone()))
                    || self.edges.contains(&(r.clone(), key.to_owned()))
            })
            .map(|r| r.0)
            .min();
        let Some(pos) = position else { return center };
        let row = self.reactions.iter().filter(|r| r.0 < pos).count();
        center + 38 * (2 * row as i32 - self.reactions.len() as i32 + 1)
    }

    /// Align single ports with their reaction row. Space multiple ports in declaration order.
    fn draw_ports(&self, out: &mut Vec<String>) {
        for (direction, side, sign) in [
            (PortDirection::Input, "left", -1),
            (PortDirection::Output, "right", 1),
        ] {
            let mut ports = self
                .ports
                .iter()
                .filter(|p| p.2 == direction)
                .collect::<Vec<_>>();
            ports.sort_by_key(|p| p.0);
            let count = ports.len() as i32;
            for (i, (_, key, _, text, multi)) in ports.into_iter().enumerate() {
                let ty = if *multi { "multi" } else { "port" };
                let y = self.port_offset(key, i as i32, count);
                let x = sign * 6;
                let inside = self.folded && self.reactions.len() > 1;
                let dx = if inside { -sign } else { sign } * (8 + text.chars().count() as i32 * 4);
                let dy = if y < 0 && !inside { -19 } else { 11 };
                out.push(format!("|{ty}#{key}| {{pin: {side}; translate: {x} {y};}} [\n|tag| {} {{translate: {dx} {dy};}}\n]",quote(text)));
            }
        }
    }
}
