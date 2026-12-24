//! Inspect linked layouts without executing firmware or counting debug bytes as memory.
use super::{inspect_artifact, MemoryRegion, MemoryRegions};

#[path = "../../../tests/support/resource_artifact.rs"]
mod fixture;
use fixture::*;

#[test]
fn elf_accounts_for_data_initializers_and_zero_filled_ram() {
    let report = inspect_artifact(&artifact(&record()), &regions()).unwrap();
    assert!(report.passed);
    let memory = report.memory.unwrap();
    assert_eq!(memory.flash_bytes, Some(48));
    assert_eq!(memory.ram_bytes, Some(48));
    assert!(!report.stack_bound_proven);
    assert_eq!(report.applications[0].scratch_bytes, 104);
}

#[test]
fn resource_records_keep_each_applications_active_invocation_capacity() {
    let mut first = record();
    let mut second = record();
    second[18] = 3;
    first.extend(second);
    let report = inspect_artifact(&artifact(&first), &regions()).unwrap();
    let [first, second] = report.applications.as_slice() else {
        panic!("expected one application per resource record");
    };
    assert_eq!(first.selections["active_invocations"], 1);
    assert_eq!(second.selections["active_invocations"], 3);
}

#[test]
fn host_rejects_exceeded_layout_budgets() {
    for (index, budget) in [(3, "state"), (4, "payload"), (5, "scratch")] {
        let mut words = record();
        words[index] = 1;
        let report = inspect_artifact(&artifact(&words), &regions()).unwrap();
        assert!(!report.passed);
        assert!(report.violations.iter().any(|item| item.contains(budget)));
    }
}

#[test]
fn inspection_rejects_missing_corrupt_and_overflowing_measurements() {
    for words in [
        vec![],
        vec![0; 43],
        {
            let mut w = record();
            w[2] = 100;
            w
        },
        {
            let mut w = record();
            w[39] = u64::MAX;
            w
        },
    ] {
        assert!(inspect_artifact(&artifact(&words), &regions()).is_err());
    }
}

#[test]
fn explicit_regions_reject_overflow_overlap_and_uncovered_memory() {
    for map in [
        MemoryRegions {
            flash: vec![MemoryRegion {
                start: u64::MAX,
                size: 2,
            }],
            ram: vec![],
        },
        MemoryRegions {
            flash: vec![
                MemoryRegion { start: 1, size: 4 },
                MemoryRegion { start: 3, size: 4 },
            ],
            ram: vec![],
        },
    ] {
        assert!(inspect_artifact(&artifact(&record()), &map).is_err());
    }
    let mut map = regions();
    map.ram[0].size = 16;
    assert!(!inspect_artifact(&artifact(&record()), &map).unwrap().passed);
}

#[test]
fn missing_map_does_not_claim_physical_bounds() {
    let report = inspect_artifact(&artifact(&record()), &MemoryRegions::default()).unwrap();
    let memory = report.memory.unwrap();
    assert!(!memory.bounds_checked);
    let memory = serde_json::to_value(memory).unwrap();
    assert!(memory["flash_bytes"].is_null());
    assert!(memory["ram_bytes"].is_null());
}

#[test]
fn allocated_metadata_is_rejected() {
    let mut bytes = artifact(&record());
    put(&mut bytes, 0x588, 2, 8);
    assert!(inspect_artifact(&bytes, &regions()).is_err());
}

#[test]
fn target_endianness_controls_record_decoding() {
    let mut bytes = artifact(&record());
    bytes[5] = 2;
    for (offset, width) in [
        (16, 2),
        (18, 2),
        (20, 4),
        (24, 8),
        (32, 8),
        (40, 8),
        (48, 4),
        (52, 2),
        (54, 2),
        (56, 2),
        (58, 2),
        (60, 2),
        (62, 2),
    ] {
        bytes[offset..offset + width].reverse();
    }
    for base in [64, 120] {
        for (field, width) in [
            (0, 4),
            (4, 4),
            (8, 8),
            (16, 8),
            (24, 8),
            (32, 8),
            (40, 8),
            (48, 8),
        ] {
            bytes[base + field..base + field + width].reverse();
        }
    }
    for base in [0x500, 0x540, 0x580] {
        for (field, width) in [
            (0, 4),
            (4, 4),
            (8, 8),
            (16, 8),
            (24, 8),
            (32, 8),
            (40, 4),
            (44, 4),
            (48, 8),
            (56, 8),
        ] {
            bytes[base + field..base + field + width].reverse();
        }
    }
    for word in bytes[0x700..].as_chunks_mut::<8>().0 {
        word.reverse();
    }
    let report = inspect_artifact(&bytes, &regions()).unwrap();
    assert!(report.passed);
    assert_eq!(report.applications[0].layouts["application"].bytes, 128);
    assert_eq!(report.memory.unwrap().flash_bytes, Some(48));
}

#[test]
fn arithmetic_overflow_is_rejected_without_wrapping() {
    let mut words = record();
    words[33] = u64::MAX - 7;
    let error = inspect_artifact(&artifact(&words), &regions()).unwrap_err();
    assert!(error.to_string().contains("arithmetic overflow"));
}

#[test]
fn arm_elf32_uses_physical_load_addresses() {
    let mut bytes = artifact(&record());
    bytes[..0x600].fill(0);
    bytes[..16].copy_from_slice(b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0");
    for (offset, value, width) in [
        (16, 2, 2),
        (18, 40, 2),
        (20, 1, 4),
        (28, 52, 4),
        (32, 0x500, 4),
        (40, 52, 2),
        (42, 32, 2),
        (44, 2, 2),
        (46, 40, 2),
        (48, 3, 2),
        (50, 1, 2),
    ] {
        put(&mut bytes, offset, value, width);
    }
    for (index, (offset, virtual_address, physical_address, file_size, memory_size)) in [
        (0x300, 0x10000000, 0x10000000, 0x20, 0x20),
        (0x400, 0x20000000, 0x10000020, 0x10, 0x30),
    ]
    .into_iter()
    .enumerate()
    {
        let p = 52 + index * 32;
        for (field, value) in [
            (0, 1),
            (4, offset),
            (8, virtual_address),
            (12, physical_address),
            (16, file_size),
            (20, memory_size),
            (24, 6),
            (28, 1),
        ] {
            put(&mut bytes, p + field, value, 4);
        }
    }
    for (index, (name, offset, size, kind)) in [(1, 0x600, 32, 3), (11, 0x700, 344, 1)]
        .into_iter()
        .enumerate()
    {
        let s = 0x528 + index * 40;
        for (field, value) in [(0, name), (4, kind), (16, offset), (20, size), (32, 8)] {
            put(&mut bytes, s + field, value, 4);
        }
    }
    let report = inspect_artifact(&bytes, &regions()).unwrap();
    assert!(report.passed);
    let memory = report.memory.unwrap();
    assert_eq!(memory.flash_bytes, Some(48));
    assert_eq!(memory.ram_bytes, Some(48));
}

#[test]
fn metadata_within_load_segment_is_rejected() {
    let mut bytes = artifact(&record());
    put(&mut bytes, 64 + 8, 0x700, 8);
    assert!(inspect_artifact(&bytes, &regions()).is_err());
}

#[test]
fn summed_output_slots_accept_independent_alignment() {
    let mut words = record();
    // A 96-byte, 32-aligned slot and a 24-byte, 8-aligned slot remain independently owned.
    words[33] = 120;
    words[34] = 32;
    let report = inspect_artifact(&artifact(&words), &regions()).unwrap();
    assert!(report.passed);
    assert_eq!(report.applications[0].scratch_bytes, 216);
}

#[test]
fn relocatable_or_unloaded_elf_cannot_claim_linked_memory_checks() {
    for kind in [1, 2, 3] {
        let mut bytes = artifact(&record());
        put(&mut bytes, 16, kind, 2);
        put(&mut bytes, 56, 0, 2);
        assert!(inspect_artifact(&bytes, &regions()).is_err());
    }
}

#[test]
fn adjacent_regions_cover_a_segment_across_the_shared_boundary() {
    let mut map = regions();
    map.ram = vec![
        MemoryRegion {
            start: 0x20000010,
            size: 0xf0,
        },
        MemoryRegion {
            start: 0x20000000,
            size: 0x10,
        },
    ];
    map.flash = vec![
        MemoryRegion {
            start: 0x10000010,
            size: 0xf0,
        },
        MemoryRegion {
            start: 0x10000000,
            size: 0x10,
        },
    ];
    let report = inspect_artifact(&artifact(&record()), &map).unwrap();
    assert!(report.passed, "{report:?}");
    let memory = report.memory.unwrap();
    assert_eq!(memory.flash_bytes, Some(48));
    assert_eq!(memory.ram_bytes, Some(48));
}
fn regions() -> MemoryRegions {
    MemoryRegions {
        flash: vec![MemoryRegion {
            start: 0x10000000,
            size: 0x100,
        }],
        ram: vec![MemoryRegion {
            start: 0x20000000,
            size: 0x100,
        }],
    }
}
