//! Check stable path encoding, canonical order and typed identity separation.

use super::*;
use std::collections::{BTreeSet, HashSet};

struct TraitlessMarker;

#[test]
fn stable_path_round_trips_canonical_text() {
    let path = StablePath::from_name("vehicle")
        .unwrap()
        .append_name("sensor/#bank[0]")
        .unwrap()
        .append_bank_index(12)
        .append_generated_ordinal(3);
    assert_eq!(path.to_string(), "vehicle/sensor%2F%23bank%5B0%5D/#b12/#g3");
    assert_eq!(path.to_string().parse::<StablePath>().unwrap(), path);
    assert_eq!(
        path.parent().unwrap().to_string(),
        "vehicle/sensor%2F%23bank%5B0%5D/#b12"
    );
}

#[test]
fn stable_path_rejects_noncanonical_aliases() {
    for invalid in [
        "",
        "/vehicle",
        "vehicle/",
        "vehicle//sensor",
        "vehicle/%2f",
        "vehicle/%41",
        "vehicle/%",
        "vehicle/#b01",
        "vehicle/#g00",
        "vehicle/#b4294967296",
        "vehicle/control\n",
    ] {
        assert!(
            invalid.parse::<StablePath>().is_err(),
            "accepted {invalid:?}"
        );
    }
}

#[test]
fn stable_path_rejects_unicode_adjacent_malformed_percent_escapes_without_panicking() {
    for invalid in ["vehicle/%Aé", "vehicle/%é", "vehicle/%Fé", "vehicle/é%"] {
        assert!(
            invalid.parse::<StablePath>().is_err(),
            "accepted {invalid:?}"
        );
    }
}

#[test]
fn typed_segments_cannot_collide_with_names() {
    let bank = StablePath::from_name("root").unwrap().append_bank_index(7);
    let named = StablePath::from_name("root")
        .unwrap()
        .append_name("#b7")
        .unwrap();
    assert_ne!(bank, named);
    assert_eq!(bank.to_string(), "root/#b7");
    assert_eq!(named.to_string(), "root/%23b7");
}

#[test]
fn compiled_identity_order_uses_canonical_encoded_text() {
    let root = StablePath::from_name("root").unwrap();
    let mut paths = [
        root.append_name("#bank[0]").unwrap(),
        root.append_bank_index(9),
        root.append_bank_index(10),
    ];

    paths.sort_by_cached_key(canonical_identity_text);

    assert_eq!(
        paths.map(|path| path.to_string()),
        ["root/#b10", "root/#b9", "root/%23bank%5B0%5D"]
    );
}

#[test]
fn binding_slot_traits_depend_only_on_stable_identity() {
    let read = BindingSlotId::<TraitlessMarker>::new("sensor/read").unwrap();
    let write = BindingSlotId::<TraitlessMarker>::new("sensor/write").unwrap();
    assert_eq!(read, read.clone());
    assert!(read < write);
    assert!(HashSet::from([read.clone()]).contains(&read));
    assert_eq!(
        BTreeSet::from([write, read.clone()])
            .into_iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>(),
        ["sensor/read", "sensor/write"]
    );
    assert_eq!(format!("{read:?}"), "BindingSlotId(\"sensor/read\")");
}

#[test]
fn binding_slot_navigation_retains_its_type_category() {
    let slot = BindingSlotId::<TraitlessMarker>::new("sensor")
        .unwrap()
        .append_name("#read")
        .unwrap()
        .append_bank_index(2)
        .append_generated_ordinal(4);
    let parent: BindingSlotId<TraitlessMarker> = slot.parent().unwrap();
    assert_eq!(slot.to_string(), "sensor/%23read/#b2/#g4");
    assert_eq!(parent.to_string(), "sensor/%23read/#b2");
}
