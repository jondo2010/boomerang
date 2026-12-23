//! Inspect the central coordination tables or serve the compiled roster over TCP.
#![deny(clippy::missing_docs_in_private_items)]

use deployment::cli;

use boomerang_central_rti::compiled::{
    hosted::{Server, DEFAULT_TIMEOUT},
    CompiledRti,
};
use boomerang_runtime_types::image::RtiImageView;

/// Generated roster and routing tables without reactor definitions.
#[allow(clippy::missing_docs_in_private_items)]
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/rti.rs"));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let view = RtiImageView::new(
        generated::COORDINATION_IMAGE,
        generated::COORDINATION_MEMBERS,
    )?;
    if let Some(address) = cli::rti()? {
        let rti = CompiledRti::coordinated(view, generated::COORDINATION_IDENTITY)?;
        let listener = std::net::TcpListener::bind(address)?;
        let bound = listener.local_addr()?;
        let server = Server::new(listener, rti, generated::wire_contract(), DEFAULT_TIMEOUT)?;
        println!("listening {bound}");
        server.serve()?;
        println!("RTI stopped");
        return Ok(());
    }
    println!(
        "members={} routes={}",
        view.members().len(),
        view.image().routes().len()
    );
    println!(
        "coordination={:?} mapping={:?}",
        generated::COORDINATION_IDENTITY,
        generated::WIRE_MAPPING
    );
    Ok(())
}
