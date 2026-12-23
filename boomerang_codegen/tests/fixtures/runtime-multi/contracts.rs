//! The source and sink exchange a move-only payload.
use crate::explicit::{body, Action, Body, Definition};
use boomerang_builder::compiler::ActionKind;

pub fn producer() -> Definition {
    Definition {
        root: "Source",
        contract: "test.multi-source",
        bounds: [8, 4096, 256, 4096],
        ports: &["output"],
        modes: &[],
        actions: vec![
            Action(
                "native",
                ActionKind::Physical {
                    minimum_delay: None,
                },
                None,
            ),
            Action(
                "again",
                ActionKind::Logical {
                    minimum_delay: None,
                },
                None,
            ),
        ],
        bodies: vec![
            Body {
                writes: &["output", "again"],
                ..body("start", "startup")
            },
            Body {
                writes: &["output"],
                ..body("next", "again")
            },
            Body {
                writes: &["output"],
                ..body("input", "native")
            },
        ],
    }
}

pub fn consumer() -> Definition {
    Definition {
        root: "Sink",
        contract: "test.multi-sink",
        bounds: [8, 4096, 256, 4096],
        ports: &["input"],
        modes: &[],
        actions: vec![],
        bodies: vec![body("receive", "input")],
    }
}
