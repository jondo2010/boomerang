//! Check typed RTI tables and contiguous relationship ranges.

use super::*;
use crate::compiler::packed::PackedSliceBuilder;

fn assert_heap_sealed<K: tinymap::Key, V>(_: &tinymap::HeapSealedTinyMap<K, V>) {}

#[test]
fn packed_relationship_owner_generates_contiguous_ranges() {
    let mut values = PackedSliceBuilder::new("test relationships");

    let first = values.try_extend_exact([1_u32, 2]).unwrap();
    let second = values.try_extend_exact([3_u32]).unwrap();

    assert_eq!(first, SliceRange::new(0, 2));
    assert_eq!(second, SliceRange::new(2, 1));
    assert_eq!(values.into_boxed_slice().as_ref(), [1, 2, 3]);
}

#[test]
fn owned_rti_image_keeps_every_dense_domain_typed() {
    fn assert_field_types(image: &OwnedRtiImage) {
        assert_heap_sealed::<FederateIndex, RtiMemberImage>(&image.members);
        assert_heap_sealed::<RtiRouteIndex, OwnedRtiRouteImage>(&image.routes);
        assert_heap_sealed::<FlowIndex, FlowId>(&image.flows);
        assert_heap_sealed::<PhysicalBoundaryIndex, PhysicalBoundaryId>(&image.physical_boundaries);
        assert_heap_sealed::<TransportCapabilityIndex, TransportCapabilityId>(
            &image.transport_capabilities,
        );
        assert_heap_sealed::<CodecCapabilityIndex, CodecCapabilityId>(&image.codec_capabilities);
    }

    let _ = assert_field_types;
}
