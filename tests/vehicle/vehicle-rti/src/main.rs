//! Independently compiled vehicle RTI.
#![deny(clippy::missing_docs_in_private_items)]

/// Generated participant definitions.
#[allow(clippy::missing_docs_in_private_items, irrefutable_let_patterns)]
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/rti.rs"));
}

#[cfg(test)]
mod tests;

/// Announce the ephemeral loopback address before serving both members.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use boomerang_central_rti::compiled::{
        hosted::{Server, DEFAULT_TIMEOUT},
        CompiledRti,
    };
    use boomerang_runtime_types::image::RtiImageView;
    use generated::*;
    let view = RtiImageView::new(COORDINATION_IMAGE, COORDINATION_MEMBERS)?;
    let rti = CompiledRti::coordinated(view, COORDINATION_IDENTITY)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = Server::new(listener, rti, wire_contract(), DEFAULT_TIMEOUT)?;
    println!("listening {address}");
    server.serve()?;
    Ok(())
}
