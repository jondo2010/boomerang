//! Inspect or run one Federate from the shared Source/Sink deployment.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_util::runner::Runner;
use deployment::cli::{self, Member};

/// Generated scheduler and boundary definitions for the producer.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod producer {
    include!(concat!(env!("OUT_DIR"), "/producer.rs"));
}

/// Generated scheduler and boundary definitions for the consumer.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod consumer {
    include!(concat!(env!("OUT_DIR"), "/consumer.rs"));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (member, address) = cli::federated()?;
    match member {
        Member::Producer => Runner::run_federate::<producer::HostedParts>(address)?,
        Member::Consumer => Runner::run_federate::<consumer::HostedParts>(address)?,
    }
    Ok(())
}
