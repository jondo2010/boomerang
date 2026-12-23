//! Allocation evidence for immutable native fan-out ownership.
use super::Meter;
use boomerang_runtime::time::ExecutionEpoch;
/// Retains and releases move-only payloads through the native metadata gate.
pub fn fan_out_leases(meter: &mut impl Meter) {
    #[derive(Debug)]
    struct MoveOnly(u32);
    let epoch = ExecutionEpoch(1);
    let owned = boomerang_hosted::OwnedLeasePool::<MoveOnly, 1>::new(epoch).unwrap();
    for _ in 0..100 {
        let first = meter.measure(|| owned.insert(MoveOnly(73))).unwrap();
        let second = meter.measure(|| owned.retain(&first)).unwrap();
        assert_eq!(meter.measure(|| second.get().0), 73);
        meter.measure(|| drop(first));
        meter.measure(|| drop(second));
    }
}
