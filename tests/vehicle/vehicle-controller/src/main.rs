//! Independently compiled vehicle controller.
#![deny(clippy::missing_docs_in_private_items)]

#[path = "reactor.rs"]
mod control;

/// Generated participant definitions.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/controller.rs"));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = generated::HostedParts::prepare(vehicle_member::profile())?;
    vehicle_member::run(parts)
}
