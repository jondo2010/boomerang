//! Owner-serialized storage for a single local enclave without routes.
use super::alloc::vec::Vec;
use super::*;
use tinymap::Key;

/// Growable admission state. Growth retains heap positions and slot generations.
pub struct LiveGate<'i> {
    /// Growable free list and tag-ordered admission heaps.
    indices: index::LiveIndices,
    /// Validated descriptor and policy identity shared with the machine.
    image: LocalScheduleView<'i>,
    /// Execution timeline shared by reservations, payloads, and samples.
    epoch: ExecutionEpoch,
    /// Bounded reservation and accepted-input records.
    slots: Vec<AdmissionEntry>,
    /// Committed computational bounds for each reactor.
    published: Vec<Option<ProgressBound>>,
    /// Records whether any reactor has published a completion bound.
    has_publications: bool,
    /// Checked revision that invalidates unfinished work and progress proofs.
    revision: u64,
    /// Earliest capture sample permitted by published progress.
    capture_floor: Option<ClockSample>,
    /// Highest observed machine tag retained as the native assignment floor.
    current: Option<Tag>,
    /// Most recently assigned native tag used to serialize arrivals.
    last_native: Option<Tag>,
    /// Number of occupied reservation and accepted-input slots.
    outstanding: u32,
    /// Authorized lifecycle control has closed fresh admission.
    closed: bool,
    /// Blocks fresh external inputs after a stop request.
    external_closed: bool,
}

impl<'i> LiveGate<'i> {
    /// Reserve the descriptor domains before starting callbacks.
    pub fn new(
        image: LocalScheduleView<'i>,
        epoch: ExecutionEpoch,
    ) -> Result<Self, ExecutionError> {
        if !image.enclave().routes().is_empty() {
            return Err(ExecutionError::Invocation);
        }
        let mut published = Vec::new();
        let n = image.enclave().reactors().len();
        published
            .try_reserve(n)
            .map_err(|_| ExecutionError::Capacity {
                resource: "publication bounds",
            })?;
        published.resize(n, None);
        let initial = image.local().capacities.admissions as usize;
        let mut gate = Self {
            indices: Default::default(),
            has_publications: false,
            published,
            slots: Vec::new(),
            image,
            epoch,
            revision: 0,
            capture_floor: None,
            current: None,
            last_native: None,
            outstanding: 0,
            closed: false,
            external_closed: false,
        };
        gate.extend(initial)?;
        Ok(gate)
    }
    /// Adds reusable slots within the admission key range.
    fn extend(&mut self, n: usize) -> Result<(), ExecutionError> {
        let old = self.slots.len();
        if n > AdmissionSlot::MAX_LEN - old
            || self.slots.try_reserve(n).is_err()
            || !self.indices.reserve(n)
        {
            return Err(ExecutionError::Capacity {
                resource: "admissions",
            });
        }
        self.slots.resize_with(old + n, Default::default);
        self.indices
            .extend(&mut TinyMapMut::from_slice(&mut self.slots), old);
        Ok(())
    }
    /// Reserve a free row before capture. No references survive growth.
    pub fn ensure_free(&mut self) -> Result<(), ExecutionError> {
        if self.indices.view().has_free() {
            return Ok(());
        }
        self.extend(
            self.slots
                .len()
                .max(1)
                .min(AdmissionSlot::MAX_LEN - self.slots.len())
                .max(1),
        )
    }
}
impl AdmissionGate for LiveGate<'_> {
    #[inline]
    fn matches_schedule(&mut self, image: &LocalScheduleView<'_>, epoch: ExecutionEpoch) -> bool {
        self.epoch == epoch && self.image.same_backing(image)
    }

    #[inline]
    fn exclusive_empty_revision(&self) -> Option<u64> {
        (self.outstanding == 0).then_some(self.revision)
    }

    /// Executes one bounded exclusive operation on the canonical admission state.
    #[inline]
    fn with<T>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> T) -> T {
        operation(&mut AdmissionState {
            indices: self.indices.view(),
            routes: TinyMapMut::from_slice(&mut []),
            image: &self.image,
            epoch: self.epoch,
            slots: TinyMapMut::from_slice(&mut self.slots),
            published: TinyMapMut::from_slice(&mut self.published),
            has_publications: &mut self.has_publications,
            revision: &mut self.revision,
            capture_floor: &mut self.capture_floor,
            current: &mut self.current,
            last_native: &mut self.last_native,
            outstanding: &mut self.outstanding,
            closed: &mut self.closed,
            external_closed: &mut self.external_closed,
        })
    }
}
