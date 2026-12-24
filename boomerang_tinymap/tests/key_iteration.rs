#![no_std]

use boomerang_tinymap::{IndexSpan, InlineStorage, Key, Keys, TinyMapBuilder, TinyMapRef};

boomerang_tinymap::key_type!(EntryKey);

/// A retained key iterator permits value mutation after the original map view ends.
#[test]
fn retained_keys_survive_owner_move_and_value_mutation() {
    let mut builder = TinyMapBuilder::<EntryKey, u8, InlineStorage<u8, 3>>::inline();
    builder.try_extend_exact([10, 20, 30].into_iter()).unwrap();
    let mut owner = builder.seal();
    let mut keys: Keys<EntryKey> = owner.as_mut().keys();
    let mut moved = owner;
    assert_eq!(keys.next(), Some(EntryKey::new(0)));
    moved.as_mut()[EntryKey::new(1)] = 99;
    assert_eq!(keys.next_back(), Some(EntryKey::new(2)));
    assert_eq!(keys.len(), 1);
    let middle = keys.next().unwrap();
    assert_eq!(middle, EntryKey::new(1));
    assert_eq!(moved.as_ref()[middle], 99);
    assert_eq!(keys.next(), None);
    assert_eq!(keys.next_back(), None);
    assert_eq!(keys.next(), None);
}

/// Empty maps and empty spans never manufacture a key.
#[test]
fn empty_domains_remain_exhausted() {
    let mut keys: Keys<EntryKey> = TinyMapRef::<EntryKey, u8>::from_slice(&[]).keys();
    assert_eq!(keys.size_hint(), (0, Some(0)));
    assert_eq!(keys.next(), None);
    assert_eq!(keys.next_back(), None);
    let mut keys = IndexSpan::<EntryKey>::new(EntryKey::MAX_LEN, 0)
        .keys()
        .unwrap();
    assert_eq!(keys.next(), None);
    assert_eq!(keys.remaining(), None);
    let mut reversed = Keys::inclusive(EntryKey::new(2), EntryKey::new(1));
    assert_eq!(reversed.next(), None);
}

/// A span iterator preserves global keys after advancement from both ends.
#[test]
fn span_iteration_preserves_remaining_global_bounds() {
    let mut keys = IndexSpan::<EntryKey>::new(7, 3).keys().unwrap();
    assert_eq!(keys.remaining(), Some((EntryKey::new(7), EntryKey::new(9))));
    assert_eq!(keys.next(), Some(EntryKey::new(7)));
    assert_eq!(keys.next_back(), Some(EntryKey::new(9)));
    assert_eq!(keys.remaining(), Some((EntryKey::new(8), EntryKey::new(8))));
    assert_eq!(keys.next(), Some(EntryKey::new(8)));
    assert_eq!(keys.len(), 0);
    assert_eq!(keys.remaining(), None);
}

/// The final valid key completes traversal without converting a one-past key.
#[test]
fn final_domain_key_exhausts_without_wraparound() {
    let last = EntryKey::from(EntryKey::MAX_LEN - 1);
    let mut keys = Keys::inclusive(last, last);
    assert_eq!(keys.len(), 1);
    assert_eq!(keys.next(), Some(last));
    assert_eq!(keys.next(), None);
    assert_eq!(keys.next_back(), None);
    let mut keys = Keys::inclusive(last, last);
    assert_eq!(keys.next_back(), Some(last));
    assert_eq!(keys.next(), None);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(last, EntryKey::new(u32::MAX));
}

/// Invalid spans fail before any conversion exceeds the key domain.
#[test]
fn invalid_spans_do_not_publish_an_iterator() {
    assert!(IndexSpan::<EntryKey>::new(usize::MAX, 2).keys().is_none());
    assert!(IndexSpan::<EntryKey>::new(EntryKey::MAX_LEN, 1)
        .keys()
        .is_none());
}
