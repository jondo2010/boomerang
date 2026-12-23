//! Scheduler-independent RTI vectors and authority checks.
use boomerang_central_rti::compiled::{CompiledRti, CoordinationIdentity, RtiReply, RtiRequest};
use boomerang_runtime_types::image::*;
#[path = "support/trace.rs"]
mod trace;
include!("support/image.rs");
use boomerang_central_rti::WireTag;
use boomerang_federated::conformance::{
    tagged_payload_exchange, Member, Outcome, ReferenceCoordinator, Route, VectorStep,
};
#[path = "conformance/vectors.rs"]
mod conformance;
#[cfg(feature = "bounded-tracing")]
#[path = "conformance/transport.rs"]
mod transport;

/// Start the authority used by FederateRunner before applying shared execution vectors.
fn coordinated_rti() -> CompiledRti<'static> {
    let mut rti = CompiledRti::coordinated(
        RtiImageView::new(RTI_IMAGE, IdentityTable::from_slice(&MEMBER_NAMES)).unwrap(),
        IDENTITY,
    )
    .unwrap();
    for member in MEMBERS {
        rti.handle(member, RtiRequest::Hello { identity: IDENTITY });
    }
    let [first, last] = MEMBERS;
    assert!(rti.handle(first, RtiRequest::Ready).is_empty());
    let start = rti.handle(last, RtiRequest::Ready);
    assert_eq!(start.len(), MEMBERS.len());
    assert!(start.iter().all(|d| d.reply == RtiReply::Start));
    rti
}

/// Test-only bridge between the portable vector domains and this fixture image.
struct ReferenceVectorAdapter;

impl ReferenceVectorAdapter {
    fn member(member: Member) -> FederateIndex {
        if member == Member::new(0) {
            MEMBERS[0]
        } else if member == Member::new(1) {
            MEMBERS[1]
        } else {
            panic!("vector member is absent from compiled fixture")
        }
    }

    fn vector_member(member: FederateIndex) -> Member {
        if member == MEMBERS[0] {
            Member::new(0)
        } else if member == MEMBERS[1] {
            Member::new(1)
        } else {
            panic!("compiled fixture member is absent from vector")
        }
    }

    fn route(route: Route) -> RtiRouteIndex {
        if route == Route::new(0) {
            RtiRouteIndex::new(0)
        } else {
            panic!("vector route is absent from compiled fixture")
        }
    }

    fn vector_route(route: RtiRouteIndex) -> Route {
        if route == RtiRouteIndex::new(0) {
            Route::new(0)
        } else {
            panic!("compiled fixture route is absent from vector")
        }
    }

    fn request(step: VectorStep) -> (FederateIndex, RtiRequest) {
        match step {
            VectorStep::Publish {
                member,
                revision,
                next_event,
            } => (
                Self::member(member),
                RtiRequest::Publish {
                    revision,
                    next_event,
                },
            ),
            VectorStep::Complete { member, tag } => {
                (Self::member(member), RtiRequest::Complete { tag })
            }
            VectorStep::Payload { member, route, tag } => (
                Self::member(member),
                RtiRequest::Payload {
                    route: Self::route(route),
                    tag,
                    payload: vec![],
                },
            ),
            VectorStep::Stop { member } => (Self::member(member), RtiRequest::Stop),
            VectorStep::ConfirmIdle { member, revision } => {
                (Self::member(member), RtiRequest::ConfirmIdle { revision })
            }
            VectorStep::Fail { member, failure } => (
                Self::member(member),
                RtiRequest::Abort {
                    message: format!("conformance transport: {failure:?}"),
                },
            ),
        }
    }

    fn observation(delivery: boomerang_central_rti::compiled::RtiDelivery) -> VectorObservation {
        let boomerang_central_rti::compiled::RtiDelivery { member, reply } = delivery;
        match reply {
            RtiReply::Start
            | RtiReply::PrepareStop
            | RtiReply::CommitStop { .. }
            | RtiReply::InputsClosed => {
                panic!("unsolicited lifecycle message in asynchronous conformance vector")
            }
            RtiReply::Grant { revision, tag } => VectorObservation::Semantic(Outcome::grant(
                Self::vector_member(member),
                revision,
                tag,
            )),
            RtiReply::Payload { route, tag, .. } => VectorObservation::Semantic(Outcome::payload(
                Self::vector_member(member),
                Self::vector_route(route),
                tag,
            )),
            RtiReply::Stopped => VectorObservation::Semantic(Outcome::Stopped {
                member: Self::vector_member(member),
            }),
            RtiReply::Started => VectorObservation::Started {
                member: Self::vector_member(member),
            },
            RtiReply::Idle { revision } => VectorObservation::Idle {
                member: Self::vector_member(member),
                revision,
            },
            RtiReply::Failed { message } => VectorObservation::Failed {
                member: Self::vector_member(member),
                message,
            },
            RtiReply::SuppressPublication { tag } => VectorObservation::Suppress {
                member: Self::vector_member(member),
                tag,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum VectorObservation {
    Semantic(Outcome),
    Started { member: Member },
    Idle { member: Member, revision: u64 },
    Failed { member: Member, message: String },
    Suppress { member: Member, tag: WireTag },
}

#[derive(Default)]
struct VectorExecution {
    observations: Vec<VectorObservation>,
    semantic_outcomes: Vec<Outcome>,
    dnet_controls: usize,
}

impl VectorExecution {
    fn record(&mut self, deliveries: Vec<boomerang_central_rti::compiled::RtiDelivery>) {
        for delivery in deliveries {
            let observation = ReferenceVectorAdapter::observation(delivery);
            self.dnet_controls +=
                usize::from(matches!(observation, VectorObservation::Suppress { .. }));
            if let VectorObservation::Semantic(outcome) = &observation {
                self.semantic_outcomes.push(*outcome);
            }
            self.observations.push(observation);
        }
    }
}

fn run_reference_vector(
    mut rti: CompiledRti<'_>,
    vector: impl IntoIterator<Item = VectorStep>,
) -> VectorExecution {
    let mut execution = VectorExecution::default();
    for step in vector {
        let (member, request) = ReferenceVectorAdapter::request(step);
        execution.record(rti.handle(member, request));
    }
    execution
}

/// Checks one hand-authored NET/DNET/LTC exchange against the portable oracle.
#[test]
fn compiled_rti_outcomes_are_permitted_by_the_reference_vector() {
    let exchange = tagged_payload_exchange();
    let (source, destination, route, tag, members, topology, vector, expected) = (
        exchange.source,
        exchange.destination,
        exchange.route,
        exchange.tag,
        exchange.members,
        exchange.topology,
        exchange.steps,
        exchange.expected_outcomes,
    );
    let mut oracle = ReferenceCoordinator::new(members, topology, 1).unwrap();
    let oracle_outcomes = vector
        .into_iter()
        .flat_map(|step| oracle.apply(step))
        .collect::<Vec<_>>();
    assert_eq!(oracle_outcomes, expected);

    let expected_observations = [
        VectorObservation::Semantic(Outcome::grant(source, 0, WireTag::FOREVER)),
        VectorObservation::Suppress {
            member: source,
            tag: WireTag::finite(0, u64::MAX),
        },
        VectorObservation::Suppress {
            member: destination,
            tag: WireTag::FOREVER,
        },
        VectorObservation::Semantic(Outcome::payload(destination, route, tag)),
        VectorObservation::Semantic(Outcome::grant(destination, 0, WireTag::FOREVER)),
    ];
    for rti in [admitted_rti(), coordinated_rti()] {
        let execution = run_reference_vector(rti, vector);
        assert_eq!(execution.observations, expected_observations);
        assert_eq!(execution.semantic_outcomes, expected);
        assert_eq!(execution.dnet_controls, 2);
    }
}

/// Rejects payload submission before the delayed source completion frontier.
#[test]
fn completed_source_cannot_emit_earlier_payload() {
    let mut rti = admitted_rti();
    publish(&mut rti, MEMBERS[0], 0, Some(WireTag::ZERO));
    rti.handle(
        MEMBERS[0],
        RtiRequest::Complete {
            tag: WireTag::finite(1, 0),
        },
    );
    let replies = rti.handle(
        MEMBERS[0],
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: WireTag::finite(1_000_000, 0),
            payload: vec![42],
        },
    );
    assert!(replies
        .iter()
        .all(|delivery| matches!(delivery.reply, RtiReply::Failed { .. })));
    assert!(rti.is_finished());
}

/// Keeps unknown upstream state and undrained payloads conservative.
#[test]
fn unknown_upstream_blocks_and_in_transit_payload_prevents_idle() {
    let mut rti = admitted_rti();
    let destination = WireTag::finite(1_000_000, 0);
    assert!(rti
        .handle(
            MEMBERS[1],
            RtiRequest::Publish {
                revision: 0,
                next_event: Some(destination)
            }
        )
        .iter()
        .all(|d| matches!(d.reply, RtiReply::SuppressPublication { .. })));
    let replies = publish(&mut rti, MEMBERS[0], 0, Some(WireTag::ZERO));
    assert!(
        matches!(replies.as_slice(), [delivery] if delivery.member == MEMBERS[0] && matches!(delivery.reply, RtiReply::Grant { .. }))
    );
    publish(&mut rti, MEMBERS[1], 1, None);
    let replies = rti.handle(
        MEMBERS[0],
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: destination,
            payload: vec![42],
        },
    );
    assert!(
        matches!(replies.first(), Some(delivery) if delivery.member == MEMBERS[1] && matches!(delivery.reply, RtiReply::Payload { .. }))
    );
    rti.handle(MEMBERS[0], RtiRequest::Complete { tag: WireTag::ZERO });
    assert!(rti
        .handle(
            MEMBERS[0],
            RtiRequest::Publish {
                revision: 1,
                next_event: None
            }
        )
        .iter()
        .all(|d| matches!(d.reply, RtiReply::SuppressPublication { .. })));
    let replies = publish(&mut rti, MEMBERS[1], 2, Some(destination));
    assert!(
        matches!(replies.as_slice(), [delivery] if matches!(delivery.reply, RtiReply::Grant { revision: 2, tag } if tag == WireTag::FOREVER))
    );
    rti.handle(MEMBERS[1], RtiRequest::Complete { tag: destination });
    publish(&mut rti, MEMBERS[1], 3, None);
    rti.handle(MEMBERS[0], RtiRequest::ConfirmIdle { revision: 1 });
    let replies = rti.handle(MEMBERS[1], RtiRequest::ConfirmIdle { revision: 3 });
    assert_eq!(
        replies
            .iter()
            .filter(|delivery| matches!(delivery.reply, RtiReply::Idle { .. }))
            .count(),
        2
    );
}

/// Preserves wakeable idle for members that have not requested termination.
#[test]
fn local_idle_is_reversible_without_terminal_participation() {
    use boomerang_central_rti::{compiled::RtiReply, WireTag};
    let mut rti = admitted_rti();
    for member in MEMBERS {
        let replies = publish(&mut rti, member, 0, None);
        assert!(
            replies.is_empty(),
            "local idle must not imply terminal participation"
        );
    }
    let replies = publish(&mut rti, MEMBERS[0], 1, Some(WireTag::ZERO));
    assert!(
        matches!(replies.as_slice(), [delivery] if matches!(delivery.reply, RtiReply::Grant { .. }))
    );
}

/// Keeps positive-delay microstep collapse from granting a destination too early.
#[test]
fn positive_delay_completion_does_not_cover_later_source_microsteps() {
    let mut rti = admitted_rti();
    let destination = WireTag::finite(1_000_000, 0);
    publish(&mut rti, MEMBERS[0], 0, Some(WireTag::ZERO));
    rti.handle(MEMBERS[0], RtiRequest::Complete { tag: WireTag::ZERO });
    let replies = publish(&mut rti, MEMBERS[1], 0, Some(destination));
    assert!(
        replies.is_empty(),
        "a later source microstep can still reach the requested destination tag"
    );
    publish(&mut rti, MEMBERS[0], 1, Some(WireTag::finite(0, 1)));
    let replies = rti.handle(
        MEMBERS[0],
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: destination,
            payload: vec![42],
        },
    );
    assert!(
        matches!(replies.as_slice(), [delivery] if matches!(delivery.reply, RtiReply::Payload { .. }))
    );
    rti.handle(
        MEMBERS[0],
        RtiRequest::Complete {
            tag: WireTag::finite(0, 1),
        },
    );
    let replies = publish(&mut rti, MEMBERS[0], 2, None);
    assert!(
        matches!(replies.as_slice(), [delivery] if matches!(delivery.reply, RtiReply::Grant { tag, .. } if tag == WireTag::FOREVER))
    );
}
/// Preserves authority when local work is discovered below an existing grant.
#[test]
fn revised_candidates_preserve_grant_horizons_for_payloads_and_completion() {
    let mut rti = admitted_rti();
    publish(&mut rti, MEMBERS[0], 0, Some(WireTag::finite(10, 0)));
    // An already queued grant can cover earlier work discovered inside the Federate.
    let replies = rti.handle(
        MEMBERS[0],
        RtiRequest::Payload {
            route: RtiRouteIndex::new(0),
            tag: WireTag::finite(1_000_005, 0),
            payload: vec![42],
        },
    );
    assert!(
        matches!(replies.as_slice(), [delivery] if matches!(delivery.reply, RtiReply::Payload { .. }))
    );
    rti.handle(
        MEMBERS[0],
        RtiRequest::Complete {
            tag: WireTag::finite(5, 0),
        },
    );
    publish(&mut rti, MEMBERS[0], 1, Some(WireTag::finite(6, 0)));
    let replies = rti.handle(
        MEMBERS[0],
        RtiRequest::Complete {
            tag: WireTag::finite(10, 0),
        },
    );
    assert!(!rti.is_finished());
    assert!(replies.is_empty());
}

/// Publishes a fixture candidate through the public RTI protocol boundary.
fn publish(
    rti: &mut CompiledRti<'_>,
    member: FederateIndex,
    revision: u64,
    next_event: Option<boomerang_central_rti::WireTag>,
) -> Vec<boomerang_central_rti::compiled::RtiDelivery> {
    rti.handle(
        member,
        boomerang_central_rti::compiled::RtiRequest::Publish {
            revision,
            next_event,
        },
    )
    .into_iter()
    .filter(|delivery| !matches!(delivery.reply, RtiReply::SuppressPublication { .. }))
    .collect()
}
