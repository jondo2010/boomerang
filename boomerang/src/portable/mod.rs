//! Allocation-free target verification for closed applications.
//!
//! Generated code uses [`Schema`] to check resource paths, payload types and reaction signatures on the target.
//! [`Target`] maps the compiled reaction indices to methods on concrete reactor states.
//! [`Dispatch`] supplies fixed storage for arguments, commands and payloads.
//! The target uses the generated tables directly and needs no graph builder.

use super::*;
use boomerang_runtime::execution::setup::BindingRegistry;
use boomerang_runtime_types::image::{ActionIndex, BindingKind, BindingSlotIndex, PortIndex};
mod dispatch;
mod routed;
#[doc(hidden)]
pub use routed::{routed_invoke, RoutedCommand};
#[doc(hidden)]
pub mod storage;
pub use dispatch::{Dispatch, Target};

/// Child path, selected implementation type and optional enclosing mode.
pub type ChildCheck = (&'static str, fn() -> TypeId, Option<&'static str>);
/// Field path, resource kind, payload schema and owning mode.
pub type FieldCheck = (
    &'static str,
    Kind,
    Option<&'static str>,
    Option<&'static str>,
);
/// Compiled expectations for one configured reactor on the target.
/// The target checks the declaration against these tables before it invokes any reaction.
pub struct Schema {
    /// Expected children in resource traversal order.
    pub children: &'static [ChildCheck],
    /// Expected resource paths, kinds, payload keys and modes.
    pub fields: &'static [FieldCheck],
    /// Methods that the selected implementation must supply.
    pub methods: &'static [Method],
}
/// Static binding information for a reaction or a deadline handler.
pub struct Method {
    /// External operation contract, or None for an ordinary callback.
    pub effect: Option<EffectContract>,
    /// Start deadline in nanoseconds and the policy for a missed deadline.
    pub deadline: Option<(u64, DeadlineMiss<&'static str>)>,
    /// Required mode name, or an empty string for an unrestricted method.
    pub mode: &'static str,
    /// Method identifier within the implementation.
    pub name: &'static str,
    /// Compiled priority used to order reactions.
    pub priority: u32,
    /// Whether the method needs exclusive access to reactor state.
    pub mutable: bool,
    /// Resource or lifecycle names that activate the reaction.
    pub triggers: &'static [&'static str],
    /// Argument bindings in Rust signature order.
    pub parameters: &'static [Parameter],
}
/// One resolved callback argument and its access to compiled resources.
pub struct Parameter {
    /// Paths and port indices for members of an indexed port collection.
    pub members: &'static [(&'static str, PortIndex)],
    /// Operation that the callback can perform through this parameter.
    pub role: Role,
    /// Resolved resource path for this argument.
    pub path: &'static str,
    /// Port index for a scalar port binding.
    pub port: Option<PortIndex>,
    /// Action index for a timer or action binding.
    pub timer: Option<ActionIndex>,
    /// Whether the callback needs a present value for this argument.
    pub required: bool,
}

/// Passes a named child configuration to the target for acceptance.
type TakeChild<'a> = dyn FnMut(&str, &dyn Any) -> bool + 'a;
/// Checks resource traversal against the compiled schema without allocation.
struct Check<'a> {
    /// Transfers each child configuration to the target.
    take: &'a mut TakeChild<'a>,
    /// Child declarations left to match in traversal order.
    children: &'a [ChildCheck],
    /// Current child name during interface traversal.
    child: Option<&'static str>,
    /// Indicates that the next resource must start a child.
    expecting_child: bool,
    /// Resolves local payload types to portable keys.
    schema: fn(TypeId) -> Option<&'static str>,
    /// Field declarations left to match in traversal order.
    remaining: &'a [FieldCheck],
    /// Mode name for resources inside the active scope.
    mode: Option<&'static str>,
    /// Common type for the mode declaration and selectors.
    group: Option<TypeId>,
    /// Distinguishes public interface traversal from private configuration.
    public: bool,
    /// Borrows a compiled path prefix to avoid a buffer for nested groups.
    path: &'static str,
    /// Records whether traversal reached a leaf or completed a child.
    visited: bool,
    /// Rejects nested indices until the current member ends.
    indexed: bool,
    /// Retains schema mismatches until traversal ends.
    invalid: bool,
}
/// Extracts the prefix and first numeric index from a member path.
fn indexed(path: &str) -> Option<(&str, usize)> {
    let (base, rest) = path.split_once('[')?;
    let (index, _) = rest.split_once(']')?;
    Some((base, index.parse().ok()?))
}
/// Checks whether an index on the port or its direct child owner projects from the base path.
fn member_of(path: &str, base: &str) -> bool {
    let Some((prefix, rest)) = path.split_once('[') else {
        return false;
    };
    let Some((_, suffix)) = rest.split_once(']') else {
        return false;
    };
    base.strip_prefix(prefix) == Some(suffix)
}
impl Check<'_> {
    /// Returns the next field path relative to its current owner.
    fn field(&self) -> Option<&'static str> {
        let path = self.remaining.first()?.0;
        match self.child {
            Some(child) => path.strip_prefix(child)?.strip_prefix('.'),
            None => Some(path),
        }
    }
}

impl Visitor for Check<'_> {
    fn index(&mut self, i: usize, width: usize) {
        let next = if self.expecting_child {
            self.children.first().map(|c| c.0)
        } else {
            self.field()
        };
        let Some(path) = next else {
            self.invalid = true;
            return;
        };
        let Some((base, index)) = indexed(path) else {
            self.invalid = true;
            return;
        };
        self.invalid |= self.indexed || index != i || i >= width;
        if i == 0 {
            // Fields follow traversal order. Several leaves can share one index.
            let lane = |name| indexed(name).filter(|(b, _)| *b == base).map(|(_, i)| i);
            let last = if self.expecting_child {
                self.children.iter().map_while(|c| lane(c.0)).last()
            } else {
                self.remaining
                    .iter()
                    .map_while(|f| {
                        let local = match self.child {
                            Some(child) => f.0.strip_prefix(child)?.strip_prefix('.')?,
                            None => f.0,
                        };
                        lane(local)
                    })
                    .last()
            };
            self.invalid |= last != width.checked_sub(1);
        }
        // Retain the index when descending into a group such as streams[0].out.
        let member = path.split_inclusive(']').next().unwrap_or_default();
        self.invalid |= indexed(member) != Some((self.path, i));
        self.path = member;
        self.indexed = true;
        self.visited = false;
    }
    fn end_index(&mut self) {
        self.invalid |= !self.indexed || !self.visited;
        self.path = indexed(self.path).map_or("", |(base, _)| base);
        self.indexed = false;
    }
    fn child(&mut self, implementation: TypeId) {
        let Some(((name, selected, scope), rest)) = self.children.split_first() else {
            self.invalid = true;
            return;
        };
        self.invalid |= !self.expecting_child
            || self.child.is_some()
            || selected() != implementation
            || *scope != self.mode
            || indexed(name).is_some() != self.indexed;
        self.children = rest;
        // Check the child's interface relative to its own index scope.
        self.indexed = false;
        self.child = Some(name);
        self.expecting_child = false;
        self.path = "";
    }
    fn child_config(&mut self, config: &dyn Any) {
        self.invalid |= !self.child.is_some_and(|name| (self.take)(name, config));
    }
    fn end_child(&mut self) {
        let Some(name) = self.child.take() else {
            self.invalid = true;
            return;
        };
        self.invalid |= !self.path.is_empty() || self.indexed;
        self.indexed = indexed(name).is_some();
        self.path = name;
        self.visited = true;
        if self.indexed {
            self.expecting_child = self
                .children
                .first()
                .and_then(|c| indexed(c.0))
                .is_some_and(|(_, i)| i != 0);
        }
    }
    fn mode(&mut self, mode: Option<ModeScope>) {
        self.invalid |= self.mode.is_some() == mode.is_some() || self.public;
        if let Some(scope) = mode {
            self.invalid |= *self.group.get_or_insert(scope.group) != scope.group;
        }
        self.mode = mode.map(|scope| scope.name);
    }
    fn enter(&mut self, name: &str) {
        let child = self.children.first().map(|c| c.0);
        self.expecting_child = !self.public
            && self.child.is_none()
            && child.is_some_and(|next| {
                let local = if self.path.is_empty() {
                    Some(next)
                } else {
                    next.strip_prefix(self.path)
                        .and_then(|p| p.strip_prefix('.'))
                };
                local.is_some_and(|p| p.split(['.', '[']).next() == Some(name))
            });
        let Some(path) = (if self.expecting_child {
            child
        } else {
            self.field()
        }) else {
            self.invalid = true;
            return;
        };
        let segment = if self.path.is_empty() {
            Some(path)
        } else {
            path.strip_prefix(self.path)
                .and_then(|rest| rest.strip_prefix('.'))
        };
        let Some(segment) = segment else {
            self.invalid = true;
            return;
        };
        let offset = path.len() - segment.len();
        let segment = segment.split('.').next().unwrap_or_default();
        let field = indexed(segment).map_or(segment, |(base, _)| base);
        self.invalid |= name != field || field.is_empty();
        self.path = &path[..offset + field.len()];
        self.visited = false;
    }
    fn exit(&mut self) {
        self.invalid |= self.path.is_empty() || !self.visited || self.expecting_child;
        self.path = self.path.rsplit_once('.').map_or("", |(parent, _)| parent);
    }
    fn leaf(&mut self, leaf: Leaf) {
        let Some(((_, kind, key, mode), rest)) = self.remaining.split_first() else {
            self.invalid = true;
            return;
        };
        self.invalid |= self.field() != Some(self.path);
        let valid_payload = match key {
            Some(key) => (self.schema)(leaf.payload) == Some(*key),
            None if matches!(kind, Kind::Modes(_)) => {
                *self.group.get_or_insert(leaf.payload) == leaf.payload
            }
            None => leaf.payload == TypeId::of::<()>(),
        };
        self.invalid |= self.path.is_empty()
            || self.visited
            || *mode != self.mode
            || *kind != leaf.kind
            || !valid_payload
            || self.expecting_child
            || (self.public || self.child.is_some()) != matches!(kind, Kind::Input | Kind::Output);
        self.remaining = rest;
        self.visited = true;
    }
}
impl Schema {
    /// Tests whether a direct child owns the named port.
    fn child_port(&self, path: &str) -> bool {
        self.children.iter().any(|child| {
            path.strip_prefix(child.0)
                .is_some_and(|rest| rest.starts_with('.'))
        })
    }

    /// Check the selected target's real resources and methods before construction.
    pub fn verify<I: ReactorImplementation, V: PayloadSet>(
        &self,
        config: &<I::Declaration as Reactor>::Config,
        mut take: impl FnMut(&str, &dyn Any) -> bool,
    ) -> ReactionResult {
        let mut check = Check {
            take: &mut take,
            children: self.children,
            child: None,
            expecting_child: false,
            remaining: self.fields,
            schema: V::schema,
            mode: None,
            group: None,
            public: true,
            path: "",
            visited: false,
            indexed: false,
            invalid: false,
        };
        I::Declaration::interface(config)?.visit(&mut check);
        check.public = false;
        I::Declaration::configure(config)?.visit(&mut check);
        if check.invalid
            || !check.children.is_empty()
            || check.child.is_some()
            || check.mode.is_some()
            || !check.path.is_empty()
            || !check.remaining.is_empty()
        {
            return Err("incompatible target fields");
        }
        I::describe(|rows| {
            if rows.len() != self.methods.len() {
                return Err("incompatible method count");
            }
            for m in self.methods {
                let row = rows
                    .iter()
                    .find(|row| row.id == m.name)
                    .ok_or("missing method")?;
                let handler = self.methods.iter().any(|body| {
                    matches!(body.deadline, Some((_, DeadlineMiss::Handler(id))) if id == m.name)
                });
                let valid = match (m.deadline, row.deadline) {
                    (Some((ns, expected)), Some((name, actual))) => {
                        actual == expected
                            && self
                                .fields
                                .iter()
                                .any(|f| f.0 == name && f.1 == Kind::Deadline(ns))
                    }
                    (None, None) => true,
                    _ => false,
                };
                if row.id != m.name
                    || u32::try_from(row.priority) != Ok(m.priority)
                    || row.mutable != m.mutable
                    || row.effect != m.effect
                    || !valid
                    || (!handler && row.mode != m.mode)
                    || (handler && (!row.mode.is_empty() || !row.triggers.is_empty()))
                    || row.args.len() != m.parameters.len()
                {
                    return Err("incompatible target method");
                }
                let mut triggers = m.triggers.iter().copied();
                let mut matches_trigger = |path: &str| {
                    let mut members = self
                        .fields
                        .iter()
                        .filter(|f| member_of(f.0, path))
                        .peekable();
                    if members.peek().is_none() {
                        triggers.next() == Some(path)
                    } else {
                        members.all(|f| triggers.next() == Some(f.0))
                    }
                };
                for trigger in row.triggers {
                    if !matches_trigger(trigger) {
                        return Err("incompatible trigger");
                    }
                }

                for (arg, p) in row.args.iter().zip(m.parameters) {
                    if arg.bank == p.members.is_empty()
                        || arg.required != p.required
                        || arg.role != p.role
                        || ((!arg.path.is_empty()
                            || matches!(arg.role, Role::Reset | Role::History))
                            && arg.path != p.path)
                    {
                        return Err("incompatible target argument");
                    }
                    if arg.bank {
                        let mut fields = self.fields.iter().filter(|f| member_of(f.0, p.path));
                        for &(path, _) in p.members {
                            let Some((name, kind, Some(key), _)) = fields.next() else {
                                return Err("missing lane");
                            };
                            if *name != path
                                || !p.role.allows(*kind, self.child_port(path))
                                || V::schema(arg.payload) != Some(*key)
                            {
                                return Err("incompatible lane");
                            }
                        }
                        if fields.next().is_some() {
                            return Err("incomplete aggregate");
                        }
                    } else if matches!(
                        p.role,
                        Role::Schedule | Role::Presence | Role::Read | Role::Write
                    ) {
                        let mut candidates = self.fields.iter().filter(|(name, kind, _, _)| {
                            let child = self.child_port(name);
                            p.role.allows(*kind, child)
                                && if arg.path.is_empty() {
                                    !child && indexed(name).is_none()
                                } else {
                                    arg.path == *name
                                }
                        });
                        let Some((name, _, key, _)) = candidates.next() else {
                            return Err("missing target resource");
                        };
                        if *name != p.path || candidates.next().is_some() {
                            return Err("ambiguous target argument");
                        }
                        let compatible = match p.role {
                            Role::Presence => true,

                            _ => key.is_some() && V::schema(arg.payload) == *key,
                        };
                        if !compatible {
                            return Err("incompatible payload");
                        }
                    }
                    if arg.trigger && !matches_trigger(p.path) {
                        return Err("incompatible argument trigger");
                    }
                }
                if !handler && row.triggers.is_empty() && !row.args.iter().any(|a| a.trigger) {
                    let i = row.inferred_trigger().ok_or("missing inferred trigger")?;
                    if !matches_trigger(m.parameters[i].path) {
                        return Err("incompatible inferred trigger");
                    }
                }
                if triggers.next().is_some() {
                    return Err("missing target trigger");
                }
            }
            Ok(())
        })
    }
}

/// The generator constructs this registry from checked executable exports.
pub struct Registry(pub &'static [BindingKind]);
impl BindingRegistry for Registry {
    fn kind(&self, key: BindingSlotIndex) -> Option<BindingKind> {
        self.0.get(key.as_u32() as usize).copied()
    }
}
