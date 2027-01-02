//! Derive structural replay candidates from the same root selection used for deployment.
#[cfg(feature = "persistence")]
use super::replay::{install_delivery, DeliveryInstaller};
use super::*;
#[cfg(feature = "persistence")]
use crate::{
    builder::compiler::{ObservationPoint, ReactorDeclaration, ReactorField},
    PayloadCodec, PersistentCapture, PortPayload,
};
use boomerang_replay::Streams;

/// Optional operations for a statically declared payload.
#[doc(hidden)]
#[cfg(feature = "persistence")]
pub struct PortCapability {
    /// Resolve the codec only after selection.
    codec: fn() -> Option<PayloadCodec>,
    /// Replay deliveries without an explicit observation handle.
    installer: DeliveryInstaller,
}

#[cfg(feature = "persistence")]
impl PortCapability {
    /// Preserve the leaf type across interface traversal.
    pub(crate) fn of<T: PortPayload>() -> Self {
        Self {
            codec: T::persistence,
            installer: install_delivery::<T>,
        }
    }
}

#[cfg(feature = "persistence")]
impl ApplicationBuilder {
    /// Associate typed capabilities with the exact names assigned by static declaration.
    pub(super) fn project<P: Resource>(
        &mut self,
        path: &str,
        instance: &Instance<impl Sized>,
    ) -> Result<()> {
        if let Some(contract) = P::interface_contract() {
            self.mode.streams.root(path, contract);
        }
        for field in self.mode.draft.fields(instance)? {
            let (point, schema) = match field {
                ReactorField::Input(name, schema) => (
                    ObservationPoint::Delivery(ReactorDeclaration::port_id(path, name)?),
                    schema,
                ),
                ReactorField::Output(name, schema) => (
                    ObservationPoint::Publication(ReactorDeclaration::port_id(path, name)?),
                    schema,
                ),
                _ => continue,
            };
            if let Some(capability) = P::capability(schema.local) {
                if let ObservationPoint::Delivery(id) = &point {
                    self.mode
                        .draft
                        .adapter(id)?
                        .get_or_init(|| capability.installer);
                }
                self.mode
                    .streams
                    .field(point, schema.local, schema.key, capability.codec);
            }
        }
        Ok(())
    }
}

/// Selected deployment roots and their cut edges in one declared application.
pub struct Boundary<'app> {
    /// Issuer of recording selectors.
    pub(super) streams: &'app Streams,
    /// Stable root identities and structural feedback candidates.
    pub(super) cut: deferred::Boundary,
}

impl Application {
    /// Select entire root trees without configuring any implementation.
    pub fn boundary<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a ComponentInstanceId>,
    ) -> Result<Boundary<'_>> {
        let mut selection = self.roots.select();
        selection.include_only(roots)?;
        Ok(Boundary {
            streams: &self.streams,
            cut: selection.boundary()?,
        })
    }
}

/// Select persistent evidence for isolated replay.
#[cfg(feature = "persistence")]
pub trait CaptureBoundary: Sized {
    /// Include incoming deliveries and publications that can influence returning deliveries.
    fn capture_boundary(self, boundary: &Boundary<'_>) -> Result<Self>;
}

#[cfg(feature = "persistence")]
impl CaptureBoundary for PersistentCapture {
    fn capture_boundary(self, boundary: &Boundary<'_>) -> Result<Self> {
        self.automatic(
            boundary.streams,
            &boundary.cut.roots,
            boundary.cut.observations.iter().cloned(),
        )
    }
}
