//! Behavioral grant checks over precomputed images; no legacy topology oracle.
use super::*;
use boomerang_runtime_types::image::{
    BoundaryId, CodecCapabilityIndex, CodecPolicy, FlowIndex, IdentityTable, RtiDependencyImage,
    RtiImage, RtiMemberImage, RtiRouteImage, SliceRange, TinyMapRef, TransportCapabilityIndex,
    TransportPolicy,
};

const A: FederateIndex = FederateIndex::new(0);
const B: FederateIndex = FederateIndex::new(1);
const C: FederateIndex = FederateIndex::new(2);
const IDENTITY: CoordinationIdentity = CoordinationIdentity::new([3; 32]);

const fn route(
    name: &'static str,
    source: FederateIndex,
    target: FederateIndex,
    delay: u64,
) -> RtiRouteImage<'static> {
    RtiRouteImage::new(
        BoundaryId::new(name),
        FlowIndex::new(0),
        None,
        None,
        BoundaryFailurePolicy::PropagateStop,
        TransportPolicy::ReliableOrderedFramed,
        CodecPolicy::CanonicalBounded,
        TimingPolicy::BestEffort,
        SecurityPolicy::None,
        TransportCapabilityIndex::new(0),
        CodecCapabilityIndex::new(0),
        source,
        target,
        delay,
    )
}

// A -> B -> C, with all direct and transitive bounds embedded in member ranges.
static CHAIN: RtiImage<'static> = RtiImage::new(
    TinyMapRef::from_slice(&[
        RtiMemberImage::new(
            RecoveryPolicy::FailStop,
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 2),
            2,
        ),
        RtiMemberImage::new(
            RecoveryPolicy::FailStop,
            SliceRange::new(0, 1),
            SliceRange::new(1, 1),
            SliceRange::new(2, 1),
            2,
        ),
        RtiMemberImage::new(
            RecoveryPolicy::FailStop,
            SliceRange::new(2, 1),
            SliceRange::new(3, 2),
            SliceRange::new(3, 0),
            2,
        ),
    ]),
    &[
        RtiDependencyImage::new(A, 0),
        RtiDependencyImage::new(A, 0),
        RtiDependencyImage::new(B, 0),
        RtiDependencyImage::new(A, 0),
        RtiDependencyImage::new(B, 0),
    ],
    &[B, C, C],
    TinyMapRef::from_slice(&[route("a-b", A, B, 0), route("b-c", B, C, 0)]),
    IdentityTable::from_slice(&["flow"]),
    IdentityTable::from_slice(&[]),
    IdentityTable::from_slice(&["ordered"]),
    IdentityTable::from_slice(&["bytes"]),
);

fn admitted(
    image: &'static RtiImage<'static>,
    identities: &'static [&'static str],
) -> CompiledRti<'static> {
    let view = RtiImageView::new(image.clone(), IdentityTable::from_slice(identities)).unwrap();
    let mut rti = CompiledRti::from_image(view, IDENTITY).unwrap();
    for member in image.members().keys() {
        let replies = rti.handle(member, RtiRequest::Hello { identity: IDENTITY });
        assert!(replies
            .iter()
            .all(|delivery| matches!(delivery.reply, RtiReply::Started)));
    }
    rti
}

fn publish(
    rti: &mut CompiledRti<'_>,
    member: FederateIndex,
    revision: u64,
    tag: Option<WireTag>,
) -> Vec<RtiDelivery> {
    rti.handle(
        member,
        RtiRequest::Publish {
            revision,
            next_event: tag,
        },
    )
}

#[test]
fn coordinator_outlives_local_image_descriptor() {
    let names = [String::from("a"), String::from("b"), String::from("c")];
    let identities = names.each_ref().map(String::as_str);
    let mut rti = {
        let image = CHAIN.clone();
        let view = RtiImageView::new(image, IdentityTable::from_slice(&identities)).unwrap();
        CompiledRti::from_image(view, IDENTITY).unwrap()
    };

    assert_eq!(rti.resolve_member("b").unwrap(), B);
    for member in [A, B, C] {
        let replies = rti.handle(member, RtiRequest::Hello { identity: IDENTITY });
        assert!(replies
            .iter()
            .all(|delivery| matches!(delivery.reply, RtiReply::Started)));
    }
    assert_eq!(rti.member_count(), 3);
}

fn grants(deliveries: Vec<RtiDelivery>) -> Vec<(FederateIndex, WireTag)> {
    deliveries
        .into_iter()
        .filter_map(|delivery| match delivery.reply {
            RtiReply::Grant { tag, .. } => Some((delivery.member, tag)),
            RtiReply::SuppressPublication { .. } => None,
            other => panic!("unexpected reply: {other:?}"),
        })
        .collect()
}

#[test]
fn transitive_source_blocks_grant_through_later_intermediate_publication() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    let early = WireTag::finite(50, 0);
    let middle = WireTag::finite(100, 0);
    let target = WireTag::finite(99, 0);
    assert_eq!(
        grants(publish(&mut rti, A, 1, Some(early))),
        [(A, WireTag::FOREVER)]
    );
    assert!(grants(publish(&mut rti, B, 1, Some(middle))).is_empty());
    assert!(grants(publish(&mut rti, C, 1, Some(target))).is_empty());
    // A's new lower bound reaches C through the compiled affected-downstream table.
    let advanced = WireTag::finite(101, 0);
    assert_eq!(
        grants(publish(&mut rti, A, 2, Some(advanced))),
        [
            (A, WireTag::FOREVER),
            (B, WireTag::finite(100, u64::MAX)),
            (C, WireTag::finite(99, u64::MAX))
        ]
    );
}

#[test]
fn chain_waits_for_each_upstream_to_advance_past_requested_tag() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    assert!(grants(publish(&mut rti, B, 1, Some(WireTag::ZERO))).is_empty());
    assert!(grants(publish(&mut rti, C, 1, Some(WireTag::ZERO))).is_empty());
    assert_eq!(
        grants(publish(&mut rti, A, 1, Some(WireTag::ZERO))),
        [(A, WireTag::FOREVER)]
    );
    let next = WireTag::finite(0, 1);
    assert_eq!(
        grants(publish(&mut rti, A, 2, Some(next))),
        [(A, WireTag::FOREVER), (B, WireTag::ZERO)]
    );
    assert_eq!(
        grants(publish(&mut rti, A, 3, Some(WireTag::finite(0, 2)))),
        [(A, WireTag::FOREVER), (B, WireTag::finite(0, 1))]
    );
    assert_eq!(
        grants(publish(&mut rti, B, 2, Some(next))),
        [(B, next), (C, WireTag::ZERO)]
    );
}

#[test]
fn completion_clears_in_transit_tag_and_reconsiders_downstream() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    let pending = WireTag::finite(0, 5);
    assert_eq!(
        grants(publish(&mut rti, A, 1, Some(pending))),
        [(A, WireTag::FOREVER)]
    );
    let payloads = rti.handle(
        A,
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: pending,
            payload: vec![42],
        },
    );
    assert!(matches!(
        payloads.as_slice(),
        [RtiDelivery {
            member: B,
            reply: RtiReply::Payload { .. }
        }]
    ));
    assert!(rti
        .handle(A, RtiRequest::Complete { tag: pending })
        .is_empty());
    assert!(grants(publish(&mut rti, A, 2, None)).is_empty());
    // B advertises later local work while the earlier delivery is still in transit.
    assert_eq!(
        grants(publish(&mut rti, B, 1, Some(WireTag::finite(0, 10)))),
        [(B, WireTag::FOREVER)]
    );
    let target = WireTag::finite(0, 9);
    assert!(grants(publish(&mut rti, C, 1, Some(target))).is_empty());
    assert_eq!(
        grants(rti.handle(B, RtiRequest::Complete { tag: pending })),
        [(C, WireTag::finite(0, 9))]
    );
}

static CYCLE: RtiImage<'static> = RtiImage::new(
    TinyMapRef::from_slice(&[
        RtiMemberImage::new(
            RecoveryPolicy::FailStop,
            SliceRange::new(0, 1),
            SliceRange::new(1, 2),
            SliceRange::new(0, 1),
            2,
        ),
        RtiMemberImage::new(
            RecoveryPolicy::FailStop,
            SliceRange::new(3, 1),
            SliceRange::new(4, 2),
            SliceRange::new(1, 1),
            2,
        ),
    ]),
    &[
        RtiDependencyImage::new(B, 10),
        RtiDependencyImage::new(A, 20),
        RtiDependencyImage::new(B, 10),
        RtiDependencyImage::new(A, 10),
        RtiDependencyImage::new(A, 10),
        RtiDependencyImage::new(B, 20),
    ],
    &[B, A],
    TinyMapRef::from_slice(&[route("a-b", A, B, 10), route("b-a", B, A, 10)]),
    IdentityTable::from_slice(&["flow"]),
    IdentityTable::from_slice(&[]),
    IdentityTable::from_slice(&["ordered"]),
    IdentityTable::from_slice(&["bytes"]),
);

#[test]
fn positive_delay_cycle_starts_after_both_members_publish() {
    let mut rti = admitted(&CYCLE, &["a", "b"]);
    assert!(grants(publish(&mut rti, A, 1, Some(WireTag::ZERO))).is_empty());
    assert_eq!(
        grants(publish(&mut rti, B, 1, Some(WireTag::ZERO))),
        [
            (B, WireTag::finite(9, u64::MAX)),
            (A, WireTag::finite(9, u64::MAX))
        ]
    );
}

#[test]
fn grant_covers_the_safe_horizon_before_the_next_possible_input() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    assert_eq!(
        grants(publish(&mut rti, A, 1, Some(WireTag::finite(50, 0)))),
        [(A, WireTag::FOREVER)]
    );
    assert_eq!(
        grants(publish(&mut rti, B, 1, Some(WireTag::finite(10, 0)))),
        [(B, WireTag::finite(49, u64::MAX))]
    );
}

#[test]
fn incoming_tag_capacity_coalesces_equal_tags_and_fails_before_forwarding() {
    // The destination's compiled resource contract reserves two incoming tags.
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    publish(&mut rti, A, 1, Some(WireTag::finite(100, 0)));
    for nanos in [1, 1, 2] {
        let replies = rti.handle(
            A,
            RtiRequest::Payload {
                route: RtiRouteIndex::new(0),
                tag: WireTag::finite(nanos, 0),
                payload: vec![42],
            },
        );
        assert!(matches!(
            replies.as_slice(),
            [RtiDelivery {
                member: B,
                reply: RtiReply::Payload { .. }
            }]
        ));
    }
    let replies = rti.handle(
        A,
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: WireTag::finite(3, 0),
            payload: vec![43],
        },
    );
    assert_eq!(replies.len(), 3);
    assert!(replies.iter().all(|reply| matches!(&reply.reply, RtiReply::Failed { message } if message.contains("in-transit tag capacity"))));
    let first_failure = match &replies[0].reply {
        RtiReply::Failed { message } => message.clone(),
        _ => unreachable!(),
    };
    let later = rti.handle(
        A,
        RtiRequest::Complete {
            tag: WireTag::finite(100, 0),
        },
    );
    assert!(
        matches!(later.as_slice(), [RtiDelivery { reply: RtiReply::Failed { message }, .. }] if message == &first_failure)
    );
}

#[test]
fn cumulative_completion_releases_bounded_accounting_for_later_tags() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    publish(&mut rti, A, 1, Some(WireTag::finite(100, 0)));
    publish(&mut rti, B, 1, Some(WireTag::finite(1, 0)));
    // Insert out of order so retirement must use tag order, not arrival order.
    for nanos in [2, 1] {
        let replies = rti.handle(
            A,
            RtiRequest::Payload {
                route: RtiRouteIndex::new(0),
                tag: WireTag::finite(nanos, 0),
                payload: vec![42],
            },
        );
        assert!(matches!(
            replies.as_slice(),
            [RtiDelivery {
                member: B,
                reply: RtiReply::Payload { .. }
            }]
        ));
    }
    rti.handle(
        B,
        RtiRequest::Complete {
            tag: WireTag::finite(1, 0),
        },
    );
    let replies = rti.handle(
        A,
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: WireTag::finite(3, 0),
            payload: vec![43],
        },
    );
    assert!(matches!(
        replies.as_slice(),
        [RtiDelivery {
            member: B,
            reply: RtiReply::Payload { .. }
        }]
    ));
    // Tag 2 still blocks C, even though B advertises much later local work.
    publish(&mut rti, B, 2, Some(WireTag::finite(50, 0)));
    assert!(grants(publish(&mut rti, C, 1, Some(WireTag::finite(2, 0)))).is_empty());
    assert_eq!(
        grants(rti.handle(
            B,
            RtiRequest::Complete {
                tag: WireTag::finite(2, 0)
            }
        )),
        [(C, WireTag::finite(2, u64::MAX))]
    );
}

#[test]
fn covered_revisions_are_answered_and_current_horizons_extend_once() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    publish(&mut rti, A, 1, Some(WireTag::finite(50, 0)));
    let horizon = WireTag::finite(49, u64::MAX);
    assert_eq!(
        grants(publish(&mut rti, B, 1, Some(WireTag::finite(10, 0)))),
        [(B, horizon)]
    );
    assert_eq!(
        grants(publish(&mut rti, B, 2, Some(WireTag::finite(20, 0)))),
        [(B, horizon)]
    );
    assert!(grants(publish(&mut rti, B, 2, Some(WireTag::finite(20, 0)))).is_empty());
    let replies = publish(&mut rti, A, 2, Some(WireTag::finite(60, 0)));
    assert!(replies.iter().any(|delivery| matches!(delivery,
        RtiDelivery { member: B, reply: RtiReply::Grant { revision: 2, tag } }
            if *tag == WireTag::finite(59, u64::MAX))));
    assert!(grants(publish(&mut rti, A, 2, Some(WireTag::finite(60, 0)))).is_empty());
}

#[test]
fn dnet_tracks_transitive_downstream_and_tightens_for_in_transit_input() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    publish(&mut rti, A, 1, Some(WireTag::finite(5, 0)));
    publish(&mut rti, B, 1, Some(WireTag::finite(20, 0)));
    let updates = publish(&mut rti, C, 1, Some(WireTag::finite(30, 0)));
    assert!(updates.iter().any(|d| d.member == A
        && matches!(d.reply, RtiReply::SuppressPublication { tag } if tag == WireTag::finite(20, 0))));
    let updates = rti.handle(
        A,
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: WireTag::finite(10, 0),
            payload: vec![1],
        },
    );
    assert!(matches!(
        updates.first().unwrap().reply,
        RtiReply::Payload { .. }
    ));
    assert!(updates.iter().any(|d| d.member == A
        && matches!(d.reply, RtiReply::SuppressPublication { tag } if tag == WireTag::finite(10, 0))));
}

#[test]
fn inverse_delay_preserves_closed_tag_bounds() {
    for (tag, nanos, expected) in [
        (WireTag::finite(20, 3), 0, WireTag::finite(20, 3)),
        (WireTag::finite(20, 3), 5, WireTag::finite(15, u64::MAX)),
        (WireTag::finite(4, 0), 5, WireTag::NEVER),
        (WireTag::NEVER, 5, WireTag::NEVER),
        (WireTag::FOREVER, 5, WireTag::FOREVER),
    ] {
        assert_eq!(subtract_delay(tag, nanos).unwrap(), expected);
    }
}

#[test]
fn positive_delay_cycle_progresses_with_delayed_completion_and_stops() {
    let mut rti = admitted(&CYCLE, &["a", "b"]);
    for revision in 1..=4 {
        let tag = WireTag::finite(i128::from(revision - 1) * 10, 0);
        let mut deliveries = publish(&mut rti, A, revision, Some(tag));
        deliveries.extend(publish(&mut rti, B, revision, Some(tag)));
        for member in [A, B] {
            assert!(deliveries.iter().any(|d| d.member == member
                && matches!(d.reply, RtiReply::Grant { tag: horizon, .. } if horizon >= tag)));
        }
        if revision < 4 {
            for (source, route) in [(A, RtiRouteIndex::new(0)), (B, RtiRouteIndex::new(1))] {
                let replies = rti.handle(
                    source,
                    RtiRequest::Payload {
                        route,
                        tag: WireTag::finite(i128::from(revision) * 10, 0),
                        payload: vec![42],
                    },
                );
                assert!(matches!(
                    replies.first().map(|d| &d.reply),
                    Some(RtiReply::Payload { .. })
                ));
            }
        }
        if revision > 1 {
            // Outputs at the next input tag precede cumulative LTC for the processed tag.
            for member in [B, A] {
                assert!(rti
                    .handle(member, RtiRequest::Complete { tag })
                    .iter()
                    .all(|d| !matches!(d.reply, RtiReply::Failed { .. })));
            }
        }
    }
    for member in [A, B] {
        publish(&mut rti, member, 5, None);
    }
    rti.handle(B, RtiRequest::ConfirmIdle { revision: 5 });
    let idle = rti.handle(A, RtiRequest::ConfirmIdle { revision: 5 });
    assert_eq!(
        idle.iter()
            .filter(|d| matches!(d.reply, RtiReply::Idle { .. }))
            .count(),
        2
    );
    for member in [B, A] {
        assert!(matches!(
            rti.handle(member, RtiRequest::Stop).as_slice(),
            [RtiDelivery {
                reply: RtiReply::Stopped,
                ..
            }]
        ));
    }
    assert!(rti.is_finished());
}
#[test]
fn dnet_tightening_reaches_idle_members_before_their_next_net() {
    let mut rti = admitted(&CHAIN, &["a", "b", "c"]);
    publish(&mut rti, A, 1, Some(WireTag::finite(5, 0)));
    publish(&mut rti, B, 1, Some(WireTag::finite(50, 0)));
    let advice = publish(&mut rti, C, 1, Some(WireTag::finite(60, 0)));
    assert!(advice.iter().any(|d| d.member == A
        && matches!(d.reply, RtiReply::SuppressPublication { tag } if tag == WireTag::finite(50, 0))));
    publish(&mut rti, A, 2, None);
    let tightened = publish(&mut rti, B, 2, Some(WireTag::finite(10, 0)));
    assert!(
        tightened.iter().any(|d| d.member == A
            && matches!(d.reply, RtiReply::SuppressPublication { tag } if tag == WireTag::finite(10, 0))),
        "an idle member can wake and suppress NET using its retained DNET advice"
    );
}

/// A downstream snapshot can precede the last upstream publication.
#[test]
fn coordinated_stop_includes_deliveries_after_the_receiver_pauses() {
    for (first, second, cutoff) in [
        (5, 0, WireTag::finite(4, 8)),
        (3, 5, WireTag::finite(7, 0)),
        (5, 3, WireTag::finite(7, 0)),
    ] {
        stop_after_delivery(first, second, cutoff);
    }
}

/// Concurrent requests select the shortest delay after the in-transit floor.
fn stop_after_delivery(first: u64, second: u64, cutoff: WireTag) {
    let view =
        RtiImageView::new(CHAIN.clone(), IdentityTable::from_slice(&["a", "b", "c"])).unwrap();
    let mut rti = CompiledRti::coordinated(view, IDENTITY).unwrap();
    for member in [A, B, C] {
        rti.handle(member, RtiRequest::Hello { identity: IDENTITY });
    }
    assert!(rti.handle(A, RtiRequest::Ready).is_empty());
    assert!(rti.handle(B, RtiRequest::Ready).is_empty());
    let start = rti.handle(C, RtiRequest::Ready);
    assert_eq!(start.len(), 3);
    assert!(start.iter().all(|d| d.reply == RtiReply::Start));
    publish(&mut rti, A, 1, Some(WireTag::ZERO));
    let prepare = rti.handle(B, RtiRequest::RequestStop { delay_nanos: first });
    assert_eq!(prepare.len(), 3);
    assert!(prepare.iter().all(|d| d.reply == RtiReply::PrepareStop));
    let early = RtiRequest::StopReady {
        floor: WireTag::finite(2, 0),
    };
    assert!(rti.handle(B, early.clone()).is_empty());
    assert!(rti
        .handle(
            A,
            RtiRequest::RequestStop {
                delay_nanos: second
            }
        )
        .is_empty());
    let tag = WireTag::finite(4, 7);
    let data = rti.handle(
        A,
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag,
            payload: vec![42],
        },
    );
    assert!(data
        .iter()
        .any(|d| matches!(d.reply, RtiReply::Payload { .. })));
    assert!(rti.handle(A, early).is_empty());
    let commit = rti.handle(
        C,
        RtiRequest::StopReady {
            floor: WireTag::finite(3, 0),
        },
    );
    assert_eq!(commit.len(), 3);
    assert!(commit
        .iter()
        .all(|d| d.reply == RtiReply::CommitStop { tag: cutoff }));
    // A's last candidate still blocks the final delivery until A stops.
    assert!(grants(publish(&mut rti, B, 1, Some(tag))).is_empty());
    let stopped = rti.handle(A, RtiRequest::Stopped);
    assert!(stopped.iter().any(|d| d.member == B
        && matches!(d.reply, RtiReply::Grant { tag: horizon, .. } if Some(horizon) == cutoff.checked_predecessor())));
    let late = publish(&mut rti, B, 2, Some(cutoff));
    assert_eq!(late.len(), 3);
    assert!(late
        .iter()
        .all(|d| matches!(d.reply, RtiReply::Failed { .. })));
}

/// An idle report can cross an incoming payload. Completion alone cannot rule out new local work.
#[test]
fn feedback_requires_fresh_idle_after_the_last_delivery() {
    let view = RtiImageView::new(CYCLE.clone(), IdentityTable::from_slice(&["a", "b"])).unwrap();
    let mut rti = CompiledRti::coordinated(view, IDENTITY).unwrap();
    for member in [A, B] {
        rti.handle(member, RtiRequest::Hello { identity: IDENTITY });
    }
    for member in [A, B] {
        rti.handle(member, RtiRequest::Ready);
    }
    publish(&mut rti, A, 1, Some(WireTag::ZERO));
    publish(&mut rti, B, 1, None);
    rti.handle(A, RtiRequest::RequestStop { delay_nanos: 0 });
    for member in [A, B] {
        rti.handle(
            member,
            RtiRequest::StopReady {
                floor: WireTag::finite(11, 0),
            },
        );
    }
    let tag = WireTag::finite(10, 0);
    let replies = rti.handle(
        A,
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag,
            payload: vec![42],
        },
    );
    assert!(matches!(replies[0].reply, RtiReply::Payload { .. }));
    let closed = |replies: Vec<RtiDelivery>| {
        replies
            .into_iter()
            .filter_map(|d| {
                assert!(!matches!(d.reply, RtiReply::Failed { .. }), "{:?}", d.reply);
                (d.reply == RtiReply::InputsClosed).then_some(d.member)
            })
            .collect::<Vec<_>>()
    };
    assert!(closed(publish(&mut rti, B, 2, None)).is_empty());
    assert!(closed(publish(&mut rti, A, 2, None)).is_empty());
    assert!(closed(publish(&mut rti, B, 3, Some(tag))).is_empty());
    assert!(closed(rti.handle(B, RtiRequest::Complete { tag })).is_empty());
    let mut members = closed(publish(&mut rti, B, 4, None));
    members.sort();
    assert_eq!(members, [A, B]);
    assert!(rti.handle(B, RtiRequest::Stopped).is_empty());
    let done = rti.handle(A, RtiRequest::Stopped);
    assert_eq!(done.len(), 2);
    assert!(done.iter().all(|d| d.reply == RtiReply::Stopped));
}
