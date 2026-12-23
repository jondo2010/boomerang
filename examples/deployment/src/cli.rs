//! Command-line selection shared by the RTI and both members.
#![deny(clippy::missing_docs_in_private_items)]

use std::net::SocketAddr;

/// Select one generated member for this process.
pub enum Member {
    /// Run the Source Enclave.
    Producer,
    /// Run the Sink Enclave.
    Consumer,
}

/// Select a member. Omit the RTI address to inspect its artifact.
pub fn federated() -> Result<(Member, Option<SocketAddr>), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let member = match args.next().as_deref() {
        Some("producer") => Member::Producer,
        Some("consumer") => Member::Consumer,
        _ => return Err("usage: federated <producer|consumer> [--rti IP:PORT]".into()),
    };
    Ok((member, address(args, "--rti")?))
}

/// Omit the listen address to inspect the RTI tables.
pub fn rti() -> Result<Option<SocketAddr>, Box<dyn std::error::Error>> {
    address(std::env::args().skip(1), "--listen")
}

/// Accept an optional flag and socket address. Reject trailing arguments.
fn address(
    mut args: impl Iterator<Item = String>,
    flag: &str,
) -> Result<Option<SocketAddr>, Box<dyn std::error::Error>> {
    match (args.next(), args.next(), args.next()) {
        (None, None, None) => Ok(None),
        (Some(option), Some(address), None) if option == flag => Ok(Some(address.parse()?)),
        _ => Err(format!("expected {flag} IP:PORT or no arguments").into()),
    }
}
