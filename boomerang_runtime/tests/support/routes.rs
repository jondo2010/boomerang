//! Allocation evidence for route ingress, reserved controls, and immutable fan-out ownership.
use super::*;
use boomerang_runtime::{
    execution::ingress::IngressBacking,
    sched::routes::{publish_progress, submit_logical, RouteProgress},
    storage::{LeaseBacking, LeaseGate, LeaseOwner, LeaseState},
};
use core::cell::RefCell;

/// Portable exclusive access to the opaque core lease state.
struct Gate<const N: usize>(RefCell<LeaseState<N>>);
impl<const N: usize> LeaseGate<N> for Gate<N> {
    fn with<R>(&self, operation: impl FnOnce(&mut LeaseState<N>) -> R) -> R {
        operation(&mut self.0.borrow_mut())
    }
}

/// Exercises bounded route operations with a payload that has no clone implementation.
pub fn admission_and_leases(meter: &mut impl Meter) {
    #[derive(Debug)]
    struct MoveOnly(u32);
    let epoch = images::profile().epoch;
    let mut arena = LeaseArena::<MoveOnly, 1>::default();
    let mut leases = LeasePool::new(epoch, &mut arena).unwrap();
    let source = meter.measure(|| leases.insert(MoveOnly(71))).unwrap();
    let first = meter.measure(|| leases.retain(&source)).unwrap();
    let second = meter.measure(|| leases.retain(&source)).unwrap();
    assert_eq!(meter.measure(|| first.get().0), 71);
    assert!(meter.measure(|| leases.release(source)).unwrap().is_none());
    assert!(meter.measure(|| leases.release(first)).unwrap().is_none());
    let reclaimed = meter.measure(|| leases.release(second)).unwrap().unwrap();
    assert_eq!(reclaimed.0, 71);

    let mut backing =
        LeaseBacking::<MoveOnly, 1, _>::new(epoch, |state| Gate(RefCell::new(state))).unwrap();
    let owner = LeaseOwner::borrowed(&mut backing).unwrap();
    let first = meter.measure(|| owner.insert(MoveOnly(72))).unwrap();
    let second = meter.measure(|| owner.retain(&first)).unwrap();
    assert_eq!(meter.measure(|| second.get().0), 72);
    assert!(meter.measure(|| first.release()).unwrap().is_none());
    let reclaimed = meter.measure(|| second.release()).unwrap().unwrap();
    assert_eq!(reclaimed.0, 72);
    assert!(meter.measure(|| owner.is_idle()));

    let ports = [PortImage::new(
        ScopeIndex::new(0),
        SliceRange::new(0, 1),
        BindingSlotIndex::new(2),
    )];
    let bindings = [
        RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
        RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
        RequiredBindingImage::new(BindingSlotId::new("cport"), BindingKind::Port),
    ];
    let routes = [RouteImage::new(
        BoundaryId::new("pipe"),
        PortIndex::new(0),
        RouteDirection::Inbound,
        TimingDomain::Logical,
        5,
    )];
    let rows = [RouteDependencyImage {
        local_source: None,
        upstream: SliceRange::new(0, 0),
        shutdown: false,
        actions: SliceRange::new(0, 0),
        reactions: SliceRange::new(0, 1),
        reactors: SliceRange::new(0, 1),
    }];
    let reactions = [ReactionIndex::new(0)];
    let reactors = [ReactorIndex::new(0)];
    let image = LocalScheduleView::new(
        EnclaveImageView::new(EnclaveImage {
            ports: TinyMapRef::from_slice(&ports),
            routes: TinyMapRef::from_slice(&routes),
            required_bindings: TinyMapRef::from_slice(&bindings),
            ..images::IMAGE.clone()
        })
        .unwrap(),
        images::LOCAL,
    )
    .unwrap()
    .with_routes(LocalRouteScheduleImage {
        routes: TinyMapRef::from_slice(&rows),
        reactions: &reactions,
        reactors: &reactors,
        ..LocalRouteScheduleImage::EMPTY
    })
    .unwrap();
    let mut gate = IngressBacking::<MoveOnly, 2, 1, 1>::new(image, epoch).unwrap();
    let signal = DeterministicSignal::default();
    let route = RouteIndex::new(0);
    let tag = Tag::new(Duration::from_nanos(12), 0);
    meter
        .measure(|| submit_logical(&mut gate, &signal, route, 1, tag, MoveOnly(11)))
        .unwrap();
    meter
        .measure(|| submit_logical(&mut gate, &signal, route, 2, tag, MoveOnly(22)))
        .unwrap();
    let rejected = meter
        .measure(|| submit_logical(&mut gate, &signal, route, 3, tag, MoveOnly(33)))
        .unwrap_err();
    assert_eq!(rejected.value.0, 33);
    assert_eq!(gate.outstanding(), 2);
    meter
        .measure(|| publish_progress(&mut gate, &signal, route, 3, RouteProgress::Sealed))
        .unwrap();
}
