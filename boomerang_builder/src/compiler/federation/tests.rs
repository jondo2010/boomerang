//! Check path delays, cycle detection and stable graph ordering.

use super::{
    analyze_federation_graph, AnalyzedFederationGraph, FederationAnalysisError, FederationDelay,
    FederationEdge,
};
use crate::compiler::{BoundaryId, FederateId};

fn federate(id: &str) -> FederateId {
    FederateId::new(id).unwrap()
}

fn edge(source: &str, target: &str, id: &str, delay_ns: u64) -> FederationEdge {
    FederationEdge::new(
        federate(source),
        federate(target),
        BoundaryId::new(id).unwrap(),
        FederationDelay::from_nanos(delay_ns),
    )
}

fn analyze(
    members: impl IntoIterator<Item = FederateId>,
    edges: impl IntoIterator<Item = FederationEdge>,
) -> Result<AnalyzedFederationGraph, FederationAnalysisError> {
    analyze_federation_graph(members, edges)
}

fn delay_for(dependencies: Option<&[(FederateId, FederationDelay)]>, source: &str) -> Option<u64> {
    dependencies?
        .iter()
        .find(|(candidate, _)| candidate == &federate(source))
        .map(|(_, delay)| delay.as_nanos())
}

#[test]
fn canonicalizes_reordered_members_and_edges() {
    let members = [federate("c"), federate("a"), federate("b")];
    let edges = [
        edge("a", "b", "route-z", 3),
        edge("b", "c", "route-a", 4),
        edge("a", "c", "route-m", 9),
    ];
    let mut reversed_members = members.clone();
    reversed_members.reverse();
    let mut reversed_edges = edges.clone();
    reversed_edges.reverse();

    let graph = analyze(members, edges).unwrap();
    assert_eq!(graph, analyze(reversed_members, reversed_edges).unwrap());
    assert_eq!(
        graph
            .members()
            .iter()
            .map(FederateId::as_str)
            .collect::<Vec<_>>(),
        vec!["a", "b", "c"]
    );
    assert_eq!(
        graph
            .edges()
            .iter()
            .map(|edge| edge.id().to_canonical_string())
            .collect::<Vec<_>>(),
        vec!["route-a", "route-m", "route-z"]
    );
}

#[test]
fn preserves_parallel_edges_but_collapses_direct_dependencies() {
    let graph = analyze(
        [federate("a"), federate("b")],
        [edge("a", "b", "slow", 5), edge("a", "b", "fast", 2)],
    )
    .unwrap();

    assert_eq!(graph.edges().len(), 2);
    assert_eq!(
        delay_for(graph.direct_incoming(&federate("b")), "a"),
        Some(2)
    );
    assert_eq!(
        graph
            .edges()
            .iter()
            .map(|edge| edge.id().to_canonical_string())
            .collect::<Vec<_>>(),
        vec!["fast", "slow"]
    );
}

#[test]
fn finds_cheaper_indirect_transitive_path_than_direct_edge() {
    let graph = analyze(
        [federate("a"), federate("b"), federate("c")],
        [
            edge("a", "b", "direct", 5),
            edge("a", "c", "via-c", 1),
            edge("c", "b", "to-b", 1),
        ],
    )
    .unwrap();

    assert_eq!(
        delay_for(graph.direct_incoming(&federate("b")), "a"),
        Some(5)
    );
    assert_eq!(
        delay_for(graph.transitive_incoming(&federate("b")), "a"),
        Some(2)
    );
}

#[test]
fn rejects_zero_delay_cycles() {
    let error = analyze(
        [federate("b"), federate("a")],
        [edge("a", "b", "a-b", 0), edge("b", "a", "b-a", 0)],
    )
    .unwrap_err();

    assert!(matches!(
        error,
        FederationAnalysisError::ZeroDelayCycle { federates }
            if federates.iter().map(FederateId::as_str).collect::<Vec<_>>() == ["a", "b"]
    ));
}

#[test]
fn accepts_positive_delay_cycles_and_includes_minimum_nonempty_self_path() {
    let graph = analyze(
        [federate("a"), federate("b")],
        [edge("a", "b", "a-b", 5), edge("b", "a", "b-a", 7)],
    )
    .unwrap();

    assert_eq!(
        delay_for(graph.transitive_incoming(&federate("a")), "a"),
        Some(12)
    );
}

#[test]
fn retains_disconnected_members_without_dependencies() {
    let graph = analyze(
        [
            federate("isolated-b"),
            federate("connected"),
            federate("isolated-a"),
        ],
        [],
    )
    .unwrap();

    for member in graph.members() {
        assert_eq!(graph.direct_incoming(member), Some(&[][..]));
        assert_eq!(graph.transitive_incoming(member), Some(&[][..]));
        assert_eq!(graph.affected_downstream(member), Some(&[][..]));
    }
}

#[test]
fn rejects_duplicate_federate_ids() {
    let error = analyze([federate("a"), federate("a")], []).unwrap_err();

    assert!(matches!(
        error,
        FederationAnalysisError::DuplicateFederateId { federate }
            if federate.as_str() == "a"
    ));
}

#[test]
fn rejects_duplicate_edge_ids() {
    let error = analyze(
        [federate("a"), federate("b"), federate("c")],
        [
            edge("a", "b", "duplicate", 1),
            edge("a", "c", "duplicate", 2),
        ],
    )
    .unwrap_err();

    assert!(matches!(
        error,
        FederationAnalysisError::DuplicateEdgeId { edge }
            if edge.to_canonical_string() == "duplicate"
    ));
}

#[test]
fn rejects_edges_with_undeclared_members() {
    let error = analyze([federate("a")], [edge("a", "missing", "a-missing", 1)]).unwrap_err();

    assert!(matches!(
        error,
        FederationAnalysisError::UndeclaredEdgeMember { edge, federate }
            if edge.to_canonical_string() == "a-missing" && federate.as_str() == "missing"
    ));
}

#[test]
fn records_affected_downstream_sets() {
    let graph = analyze(
        [
            federate("isolated"),
            federate("b"),
            federate("a"),
            federate("c"),
        ],
        [
            edge("a", "b", "a-b", 2),
            edge("a", "c", "a-c", 1),
            edge("c", "b", "c-b", 1),
        ],
    )
    .unwrap();

    assert_eq!(
        graph
            .affected_downstream(&federate("a"))
            .unwrap()
            .iter()
            .map(FederateId::as_str)
            .collect::<Vec<_>>(),
        vec!["b", "c"]
    );
    assert_eq!(
        graph.affected_downstream(&federate("isolated")),
        Some(&[][..])
    );
}

#[test]
fn rejects_accumulated_delay_overflow() {
    let error = analyze(
        [federate("a"), federate("b"), federate("c")],
        [edge("a", "b", "a-b", u64::MAX), edge("b", "c", "b-c", 1)],
    )
    .unwrap_err();

    assert!(matches!(
        error,
        FederationAnalysisError::AccumulatedDelayOverflow { from, target }
            if from.as_str() == "a" && target.as_str() == "c"
    ));
}
