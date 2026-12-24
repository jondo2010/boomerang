//! Hand-checked linked ELF data shared by inspector and Cargo command tests.

pub fn put(bytes: &mut [u8], offset: usize, value: u64, width: usize) {
    bytes[offset..offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
}

// ELF64 with flash text, RAM data with flash initializers, zero-filled RAM, and INFO metadata.
pub fn artifact(words: &[u64]) -> Vec<u8> {
    let names = b"\0.shstrtab\0.boomerang.resources\0";
    let mut bytes = vec![0; 0x700 + words.len() * 8];
    bytes[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    for (offset, value, width) in [
        (16, 2, 2),
        (18, 62, 2),
        (20, 1, 4),
        (32, 64, 8),
        (40, 0x500, 8),
        (52, 64, 2),
        (54, 56, 2),
        (56, 2, 2),
        (58, 64, 2),
        (60, 3, 2),
        (62, 1, 2),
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
        let p = 64 + index * 56;
        for (field, value, width) in [
            (0, 1, 4),
            (4, 6, 4),
            (8, offset, 8),
            (16, virtual_address, 8),
            (24, physical_address, 8),
            (32, file_size, 8),
            (40, memory_size, 8),
            (48, 1, 8),
        ] {
            put(&mut bytes, p + field, value, width);
        }
    }
    bytes[0x600..0x600 + names.len()].copy_from_slice(names);
    for (index, (name, offset, size, kind)) in [
        (1, 0x600, names.len() as u64, 3),
        (11, 0x700, words.len() as u64 * 8, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let s = 0x540 + index * 64;
        for (field, value, width) in [
            (0, name, 4),
            (4, kind, 4),
            (24, offset, 8),
            (32, size, 8),
            (48, 8, 8),
        ] {
            put(&mut bytes, s + field, value, width);
        }
    }
    for (index, word) in words.iter().enumerate() {
        put(&mut bytes, 0x700 + index * 8, *word, 8);
    }
    bytes
}

pub fn record() -> Vec<u64> {
    // Header, budgets, ABI/counts/capacities, then twelve size/alignment pairs.
    let mut words = vec![
        0x424f4f4d52455331,
        0,
        43,
        32,
        32,
        256,
        0,
        2,
        1,
        1,
        1,
        1,
        1,
        16,
        16,
        16,
        16,
        16,
        1, // Compiled active-invocation capacity.
    ];
    for (size, align) in [
        (16, 8),
        (24, 8),
        (32, 8),
        (8, 8),
        (16, 8),
        (16, 8),
        (8, 8),
        (8, 8),
        (8, 8),
        (8, 8),
        (128, 8),
        (16, 8),
    ] {
        words.extend([size, align]);
    }
    words
}
