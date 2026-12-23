//! Inspect or run one Federate from the shared Source/Sink deployment.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_hosted::{federated::PreparedFederate, FederateRunner};
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    time::ExecutionEpoch,
};
use deployment::cli::{self, Member};
use std::net::SocketAddr;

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
    let profile = ExecutionProfile {
        epoch: ExecutionEpoch(1),
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    };
    match member {
        Member::Producer => run(producer::HostedParts::prepare(profile)?, address),
        Member::Consumer => run(consumer::HostedParts::prepare(profile)?, address),
    }
}

/// Inspect the selected artifact or run its prepared scheduler through the RTI.
fn run<P: PreparedFederate>(
    parts: P,
    address: Option<SocketAddr>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(address) = address {
        let report = FederateRunner::default().run(parts, address);
        if let Some(failure) = report.failure {
            return Err(failure.into());
        }
        if !report.shutdown_acknowledged || report.stop_tag.is_none() {
            return Err("incomplete RTI shutdown".into());
        }
        for (enclave, execution) in report.enclaves {
            deployment::report_enclave(enclave.as_str(), &execution)?;
        }
    } else {
        let identity = P::contract().handshake(P::MEMBER)?;
        let member = identity.member;
        println!("member={member} enclaves={:?}", P::ENCLAVES);
        println!(
            "coordination={:?} mapping={:?}",
            identity.coordination, identity.mapping
        );
    }
    Ok(())
}
