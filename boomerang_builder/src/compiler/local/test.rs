//! Independent expected sets for host fixed-point and capacity contracts.
use super::*;

#[test]
fn closure_preserves_independence_and_transitive_consequences() {
    let keys = (0..4).map(ReactionIndex::new).collect::<Vec<_>>();
    let owners = (0..4).map(ReactorIndex::new).collect::<Vec<_>>();
    let edges = [
        BTreeSet::from([keys[1]]),
        BTreeSet::from([keys[2]]),
        BTreeSet::from([keys[1]]),
        BTreeSet::new(),
    ];
    let result = affected_fixed_point(&edges, &owners);
    assert_eq!(result[0], BTreeSet::from([owners[0], owners[1], owners[2]]));
    assert_eq!(result[1], BTreeSet::from([owners[1], owners[2]]));
    assert_eq!(result[3], BTreeSet::from([owners[3]]));
}

#[test]
fn command_journals_require_checked_combined_capacity() {
    assert!(PortableOptions {
        commands_per_invocation: u32::MAX,
        ..PortableOptions::default()
    }
    .validate()
    .is_err());
    for width in [0, u32::MAX] {
        assert!(PortableOptions {
            active_invocations: width,
            ..PortableOptions::default()
        }
        .validate()
        .is_err());
    }
    assert!(PortableOptions::default().validate().is_ok());
}

#[test]
fn modal_projection_includes_callback_free_descendants_and_excludes_untouched_modes() {
    // The active target contains callback-free B. Another inactive mode contains C.
    let scopes = [
        (None, 0, 0, 5),
        (Some(0), 0, 5, 2),
        (Some(0), 0, 7, 2),
        (Some(1), 1, 9, 1),
        (Some(2), 2, 10, 1),
    ]
    .map(|(parent, owner, start, len)| {
        ScopeImage::new(
            parent.map(ScopeIndex::new),
            ReactorIndex::new(owner),
            None,
            SliceRange::new(start, len),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        )
    });
    let descendants = [0, 1, 2, 3, 4, 1, 3, 2, 4, 3, 4].map(ScopeIndex::new);
    let actual = modal_owners(
        TinyMapRef::from_slice(&scopes),
        &descendants[5..7],
        ScopeIndex::new(1),
    );
    assert_eq!(
        actual,
        BTreeSet::from([ReactorIndex::new(0), ReactorIndex::new(1)])
    );
    let actual = modal_owners(
        TinyMapRef::from_slice(&scopes),
        &descendants[7..9],
        ScopeIndex::new(2),
    );
    assert_eq!(
        actual,
        BTreeSet::from([ReactorIndex::new(0), ReactorIndex::new(2)])
    );
}
