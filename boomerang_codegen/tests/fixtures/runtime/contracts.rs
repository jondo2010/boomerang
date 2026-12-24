//! Explicit callback contracts for the portable execution cases.
use crate::explicit::{body, Action, Body, Definition};
use boomerang_builder::compiler::{
    ActionKind,
    ModeTransitionKind::{History, Reset},
    SignedDuration,
};

/// Declare a logical action with no minimum delay.
fn logical(name: &'static str, scope: Option<&'static str>) -> Action {
    Action(
        name,
        ActionKind::Logical {
            minimum_delay: None,
        },
        scope,
    )
}

/// Declare a timer with nanosecond intervals.
fn timer(
    name: &'static str,
    offset: i64,
    period: Option<i64>,
    scope: Option<&'static str>,
) -> Action {
    Action(
        name,
        ActionKind::Timer {
            offset: Some(SignedDuration::nanoseconds(offset)),
            period: period.map(SignedDuration::nanoseconds),
        },
        scope,
    )
}

/// Two instances share the same target module.
pub fn node() -> Definition {
    Definition {
        root: "Node",
        contract: "test.generated-next",
        bounds: [16, 4096, 1024, 8192],
        ports: &["input", "output"],
        actions: vec![logical("later", None), logical("count", None)],
        modes: &["active"],
        bodies: vec![
            Body {
                writes: &["later", "count", "output"],
                ..body("start", "startup")
            },
            body("receive", "input"),
            body("delayed", "later"),
            body("number", "count"),
            Body {
                scope: Some("active"),
                ..body("entered", "startup")
            },
            Body {
                writes: &["later"],
                ..body("finish", "shutdown")
            },
        ],
    }
}

/// Select the single-reactor scenario for the requested Cargo feature.
pub fn scenario(case: &str) -> Definition {
    let bounds = [16, 4096, 1024, 16384];
    let active = Some("active");
    match case {
        "reset" => Definition {
            root: "ResetNode",
            contract: "test.generated-reset",
            bounds,
            ports: &[],
            actions: vec![logical("later", active), timer("cut", 5, None, None)],
            modes: &["active"],
            bodies: vec![
                Body {
                    writes: &["later"],
                    ..body("start", "startup")
                },
                Body {
                    transition: Some(("active", Reset)),
                    ..body("restart", "cut")
                },
                Body {
                    scope: active,
                    ..body("delivered", "later")
                },
                Body {
                    scope: active,
                    ..body("reentered", "reset")
                },
            ],
        },
        "hosted" => Definition {
            root: "External",
            contract: "test.generated-hosted",
            bounds,
            ports: &[],
            actions: vec![
                Action(
                    "native",
                    ActionKind::Physical {
                        minimum_delay: None,
                    },
                    None,
                ),
                timer("fire", 5000000, None, None),
            ],
            modes: &[],
            bodies: vec![
                body("start", "startup"),
                Body {
                    external: true,
                    ..body("device", "fire")
                },
                Body {
                    writes: &["native"],
                    ..body("input", "native")
                },
                body("finish", "shutdown"),
            ],
        },
        "release" => Definition {
            root: "ReleaseNode",
            contract: "test.generated-current-port-release",
            bounds,
            ports: &["output"],
            actions: vec![logical("later", None)],
            modes: &[],
            bodies: vec![
                Body {
                    writes: &["output", "later"],
                    ..body("start", "startup")
                },
                body("next", "later"),
            ],
        },
        "timer" => Definition {
            root: "Periodic",
            contract: "test.generated-periodic",
            bounds,
            ports: &[],
            actions: vec![logical("later", None), timer("tick", 5, Some(5), None)],
            modes: &[],
            bodies: vec![
                Body {
                    writes: &["later"],
                    ..body("start", "startup")
                },
                body("microstep", "later"),
                body("timer", "tick"),
                body("finish", "shutdown"),
            ],
        },
        "modal" => Definition {
            root: "Modal",
            contract: "test.generated-modal",
            bounds,
            ports: &[],
            actions: vec![timer("tick", 5, Some(2), active)],
            modes: &["active", "idle"],
            bodies: vec![Body {
                scope: active,
                transition: Some(("active", Reset)),
                ..body("timer", "tick")
            }],
        },
        "history" => Definition {
            root: "HistoryNode",
            contract: "test.generated-history",
            bounds,
            ports: &[],
            actions: vec![
                logical("later", active),
                timer("leave", 5, None, None),
                timer("resume", 10, None, None),
            ],
            modes: &["active", "idle"],
            bodies: vec![
                Body {
                    transition: Some(("idle", Reset)),
                    ..body("exit", "leave")
                },
                Body {
                    transition: Some(("active", History)),
                    ..body("enter", "resume")
                },
                Body {
                    scope: active,
                    writes: &["later"],
                    ..body("start", "startup")
                },
                Body {
                    scope: active,
                    ..body("receive", "later")
                },
            ],
        },
        "deadline" => Definition {
            root: "DeadlineNode",
            contract: "test.generated-deadline",
            bounds,
            ports: &[],
            actions: vec![],
            modes: &[],
            bodies: vec![
                Body {
                    external: true,
                    ..body("body", "startup")
                },
                Body {
                    name: "handler",
                    external: true,
                    ..Body::default()
                },
            ],
        },
        _ => unreachable!("unknown fixture"),
    }
}
