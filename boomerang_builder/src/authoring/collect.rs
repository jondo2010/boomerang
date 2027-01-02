//! Collect interface and private resource declarations.

use super::*;
use boomerang_runtime_types::image::DeadlineMiss;
use core::any::TypeId;

/// One step from the reactor root to a resource.
enum Segment {
    /// Named field in a resource bundle.
    Field(String),
    /// Zero-based position in a bank.
    Index(usize),
}

/// Collect the public interface and private resources of one reactor.
///
/// Start with [`Collector::default`]. Visit the public ports first.
/// Call [`Self::begin_private`] before visiting private resources and children.
/// Pair each entry with its matching exit, even for an empty group.
///
/// The collector records traversal errors until [`Self::resolve`] consumes it.
pub struct Collector<K> {
    /// Steps to the current field in traversal order.
    path: Vec<Segment>,
    /// Resource leaves with their resolved paths and payload types.
    pub(super) fields: Vec<Field<K>>,
    /// Whether the traversal still covers the public interface.
    public: bool,
    /// Child declarations in traversal order.
    pub(super) children: tinymap::TinyMap<ChildKey, Instance>,
    /// Key of the child whose ports the collector visits.
    child: Option<ChildKey>,
    /// Mode scopes that the traversal has entered.
    mode: Vec<&'static str>,
    /// Index steps in the current path. Each step identifies the field it indexes.
    indices: Vec<(usize, crate::compiler::BankMember)>,
    /// Records any invalid declaration or traversal step.
    pub(super) invalid: bool,
}
impl<K: ResourceKind> Default for Collector<K> {
    fn default() -> Self {
        Self {
            public: true,
            path: Vec::new(),
            fields: Vec::new(),
            children: tinymap::TinyMap::new(),
            child: None,
            mode: Vec::new(),
            indices: Vec::new(),
            invalid: false,
        }
    }
}
impl<K: ResourceKind> Collector<K> {
    /// Finish the public interface at the reactor root. All subsequent fields are private to this reactor.
    pub fn begin_private(&mut self) {
        self.invalid |= !self.balanced();
        self.public = false;
    }
    /// Check that the traversal has left all resource scopes.
    pub(super) fn balanced(&self) -> bool {
        self.path.is_empty()
            && self.child.is_none()
            && self.mode.is_empty()
            && self.indices.is_empty()
    }
    /// Derive the concrete path and its bank metadata from the same traversal.
    fn path(&self) -> (String, Option<BankProjection>) {
        use std::fmt::Write;
        let mut result = String::new();
        // A projection removes only its own index. Keep the owning child index.
        let mut remaining = self.indices.len();
        for part in &self.path {
            match part {
                Segment::Field(name) => {
                    if !result.is_empty() {
                        result.push('.')
                    }
                    result.push_str(name);
                }
                Segment::Index(i) => {
                    remaining -= 1;
                    if remaining > 0 {
                        write!(result, "[{i}]").unwrap();
                    }
                }
            }
        }
        let Some(&(segment, member)) = self.indices.last() else {
            return (result, None);
        };
        let projection = BankProjection {
            base: result.into(),
            segment,
            member,
        };
        (projection.path(), Some(projection))
    }

    /// Enter a mode scope with `Some(name)`. Leave it with `None`. Mode scopes cannot nest.
    pub fn mode(&mut self, m: Option<&'static str>) {
        if let Some(m) = m {
            self.invalid |= !self.mode.is_empty();
            self.mode.push(m)
        } else {
            self.invalid |= self.mode.pop().is_none();
        }
    }
    /// Register a direct child at the current private field and return its plan key.
    /// Visit only its interface ports here. Call [`Self::end_child`] after the last port.
    pub fn child(&mut self, implementation: TypeId) -> ChildKey {
        if self.child.is_some() || self.public {
            self.invalid = true;
        }
        let (path, projection) = self.path();
        let key = self.children.insert(Instance {
            path,
            projection,
            implementation,
            mode: self.mode.last().copied(),
        });
        self.child = Some(key);
        key
    }
    /// Finish the current child interface. The next field belongs to the parent again.
    pub fn end_child(&mut self) {
        self.invalid |= self.child.take().is_none();
    }
    /// Enter member `i` of a bank with `width` members.
    /// Visit members in order from zero. A child bank can own a bank of ports.
    pub fn index(&mut self, i: usize, width: usize) {
        let child_depth = usize::from(
            self.child
                .is_some_and(|key| self.children[key].projection.is_some()),
        );
        if self.invalid
            || self.indices.len() != child_depth
            || !matches!(self.path.last(), Some(Segment::Field(_)))
        {
            self.invalid = true;
            return;
        }
        let member = u32::try_from(i)
            .ok()
            .zip(u32::try_from(width).ok())
            .and_then(|(i, width)| crate::compiler::BankMember::new(i, width).ok());
        let Some(member) = member else {
            self.invalid = true;
            return;
        };
        let segment = self.path.len() - self.indices.len() - 1;
        self.indices.push((segment, member));
        self.path.push(Segment::Index(i));
    }
    /// Leave the current member and restore the bank path.
    pub fn end_index(&mut self) {
        self.invalid |= !matches!(self.path.pop(), Some(Segment::Index(_)));
        self.invalid |= self.indices.pop().is_none();
    }

    /// Append one field name to the current path. Use [`Self::index`] for a bank member.
    /// Names must be nonempty and cannot contain `.`, `[`, or `]`.
    pub fn enter(&mut self, name: &str) {
        self.invalid |= name.is_empty() || name.contains(['.', '[', ']']);
        self.path.push(Segment::Field(name.into()));
    }
    /// Remove the most recent field name from the path.
    pub fn exit(&mut self) {
        self.invalid |= !matches!(self.path.pop(), Some(Segment::Field(_)));
    }
    /// Record a resource at the current path with its host payload type.
    /// Only ports can appear on a public interface or a child interface.
    pub fn leaf(&mut self, kind: K, payload: TypeId) {
        self.invalid |= self.path.is_empty()
            || (self.public || self.child.is_some())
                && !matches!(kind.shape(), Shape::Input | Shape::Output);
        let (path, projection) = self.path();
        self.fields.push(Field {
            path,
            kind,
            payload,
            public: self.public,
            child: self.child,
            mode: self.mode.last().copied(),
            projection,
        });
    }

    /// Bind the signatures in `rows` to the collected fields for implementation `owner`.
    ///
    /// An empty selector requests a unique local resource that accepts the requested role.
    /// The resolver checks the payload type after selection. Child ports require explicit paths.
    /// A deadline handler inherits its primary reaction's triggers and mode.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic for invalid traversal, duplicate paths, or inconsistent modes and timers.
    /// Binding fails for ambiguous selectors, incompatible payloads, conflicting writes, or unavailable capabilities.
    /// A required payload must come from the only trigger.
    pub fn resolve<R: ParameterRole<Kind = K>>(
        self,
        owner: TypeId,
        rows: &[Signature<'_, R>],
        info: Availability,
    ) -> Result<Plan<K, R>, String> {
        if self.invalid || !self.balanced() {
            return Err(
                "unsupported nested bank, nested mode scope or non-port interface field".into(),
            );
        }
        let fields = self.fields;
        if fields.iter().any(|f| f.mode.is_some())
            && !fields
                .iter()
                .any(|f| matches!(f.kind.shape(), Shape::Modes(_)))
        {
            return Err("missing mode group".into());
        }

        if fields
            .iter()
            .filter(|f| matches!(f.kind.shape(), Shape::Modes(_)))
            .count()
            > 1
        {
            return Err("multiple mode groups".into());
        }
        for f in &fields {
            if matches!(
                f.kind.shape(),
                Shape::Timer {
                    period: Some(0),
                    ..
                }
            ) {
                return Err(format!("zero timer period for {}", f.path));
            }
        }
        let fields = fields.into_iter().collect::<tinymap::TinyMap<_, _>>();
        let resources = resolve::Resources::new(fields.as_view())?;
        let handlers: std::collections::BTreeSet<_> = rows
            .iter()
            .filter_map(|row| match row.deadline {
                Some((_, DeadlineMiss::Handler(name))) => Some(name),
                _ => None,
            })
            .collect();
        let mut methods = Vec::new();
        let rows = tinymap::TinyMapRef::from_slice(rows);
        for (index, row) in rows.iter().filter(|(_, row)| !handlers.contains(row.id)) {
            let mut primary = resolve::callback(owner, &resources, index, row, None, info)?;
            if let Some((_, DeadlineMiss::Handler(name))) = row.deadline {
                let (handler_index, handler) = rows
                    .iter()
                    .find(|(_, h)| h.id == name)
                    .ok_or("missing handler")?;
                primary.handler = Some(Box::new(resolve::callback(
                    owner,
                    &resources,
                    handler_index,
                    handler,
                    Some(&primary),
                    info,
                )?));
            }
            methods.push(primary);
        }
        Ok(Plan {
            banks: resources.banks,
            children: self.children,
            fields,
            methods,
        })
    }
}
