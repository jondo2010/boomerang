//! Validate typed occurrences without accumulating histories.
use super::*;
use tinymap::Key;

/// Metadata retained for each indexed channel.
pub struct Profile {
    /// Canonical port path.
    pub path: String,
    /// Maximum decoded size of a single value.
    pub peak: usize,
    /// Number of occurrences.
    pub count: u64,
    /// Largest number of occurrences at one full tag.
    pub group: usize,
    /// Exact final tag for checking shutdown delivery.
    last: Option<Tag>,
    /// Concrete decoder bound to this declaration.
    pub codec: PayloadCodec,
    /// True for delivery channels.
    pub delivery: bool,
}

/// Adapter for storage that owns the payloads after validation.
pub struct Preflight<C> {
    /// Share schema, ordering, digest and completion checks with typed loading.
    import: Import<C>,
    /// Retain only the maximum size and extent for each channel.
    profiles: Vec<Profile>,
}

/// Sealed evidence. The empty history vectors never escape this type.
pub struct Validated<C> {
    /// Original configuration, owner and termination.
    bundle: RecordingBundle<C>,
    /// Channel bounds in manifest order.
    pub profiles: Vec<Profile>,
}

impl<C: Facet<'static>> Preflight<C> {
    /// Check every binding before accepting data.
    pub fn new(app: &impl Declarations, manifest: &Manifest) -> Result<Self> {
        let import = Import::new(app, manifest)?;
        let bindings = import
            .bundle
            .history
            .bindings
            .as_ref()
            .context("missing bindings")?;
        let profiles = import
            .validation
            .index
            .values()
            .zip(&manifest.streams)
            .map(|(&i, c)| Profile {
                path: c.path.clone(),
                peak: 0,
                group: 0,
                count: 0,
                last: None,
                codec: bindings[i].codec,
                delivery: c.delivery,
            })
            .collect();
        Ok(Self { import, profiles })
    }

    /// Verify one payload and let the application inspect it before dropping it.
    pub fn push(
        &mut self,
        event: Event<'_>,
        visit: &mut impl FnMut(&str, Tag, &dyn Any) -> Result<()>,
    ) -> Result<()> {
        self.push_indexed(event, |_, path, tag, value| visit(path, tag, value))
    }

    /// Supply the validated manifest index for a visitor with per-channel state.
    pub fn push_indexed(
        &mut self,
        event: Event<'_>,
        mut visit: impl FnMut(usize, &str, Tag, &dyn Any) -> Result<()>,
    ) -> Result<()> {
        let i = self.import.validation.accept(event)?;
        self.import.validation.failed = true;
        let profile = &mut self.profiles[i.index()];
        profile.peak = profile
            .peak
            .max((profile.codec.decoded_bytes)(event.payload)?);
        let value = (profile.codec.decode)(event.payload)
            .with_context(|| format!("corrupt payload at {}", event.point))?;
        visit(i.index(), &profile.path, event.tag, value.as_ref())?;
        profile.group = profile.group.max(
            usize::try_from(event.ordinal)?
                .checked_add(1)
                .context("ordinal overflow")?,
        );
        profile.last = Some(event.tag);
        profile.count += 1;
        self.import.validation.failed = false;
        Ok(())
    }

    /// Require the complete evidence chain even for unselected channels.
    pub fn finish(
        self,
        end: FinalEvidence,
        parent: Option<[u8; 32]>,
        change: Option<OverrideEvidence>,
        dependencies: Option<DependencyEvidence>,
    ) -> Result<Validated<C>> {
        let bundle = self
            .import
            .with_override_evidence(change)
            .finish_with_dependencies(end, parent, dependencies)?;
        Ok(Validated {
            bundle,
            profiles: self.profiles,
        })
    }
}

impl<C> Validated<C> {
    /// Access the reference graph and termination for indexed validation.
    #[doc(hidden)]
    pub fn reference(&self) -> &Recording {
        self.bundle.history()
    }
    /// Original application settings.
    pub fn configuration(&self) -> &C {
        self.bundle.configuration()
    }
    /// Source environment.
    pub fn provenance(&self) -> &Provenance {
        self.bundle.provenance()
    }
    /// True for a complete graceful execution.
    pub fn is_graceful(&self) -> bool {
        matches!(
            self.bundle.history.execution(),
            Some((Terminal::Graceful, _, false))
        )
    }
    /// Resolve the declaration, type and exact delivery extent.
    pub fn delivery(&self, owner: &Streams, destination: &PortId, ty: TypeId) -> Result<usize> {
        let history = self.bundle.history();
        history.delivery_history(owner, destination, ty)?;
        let i = history.index[&ObservationPoint::Delivery(destination.clone())].index();
        let boundary = history.complete_boundary()?;
        ensure!(
            self.profiles[i].last.is_none_or(|tag| tag < boundary),
            "cannot replay a shutdown delivery at {destination} ({boundary})"
        );
        Ok(i)
    }
}
