#![no_std]
#![no_main]

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

use boomerang_embassy::EmbassyLeaseStorage;
use boomerang_runtime::execution::{
    deployment::PrepareDeployment,
    setup::{ExecutionProfile, Pacing},
};
use boomerang_runtime::time::ExecutionEpoch;
use embassy_executor::Spawner;
use embassy_rp::{
    gpio::{Level, Output},
    peripherals::PIN_14,
    Peri,
};
use embassy_time::Instant;
use panic_halt as _;

/// Board binding for the shared LED reactor.
struct Led(Output<'static>);
impl Led {
    fn set(&mut self, high: bool) {
        self.0
            .set_level(if high { Level::High } else { Level::Low });
    }
}
mod components;

#[cfg(feature = "dual")]
mod dual;
#[cfg(not(feature = "dual"))]
mod single;

#[link_section = ".start_block"]
#[used]
pub static IMAGE_DEF: embassy_rp::block::ImageDef = embassy_rp::block::ImageDef::secure_exe();

#[allow(dead_code, irrefutable_let_patterns, unexpected_cfgs)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
}

/// One profile for every Enclave in this execution.
const PROFILE: ExecutionProfile = ExecutionProfile {
    epoch: ExecutionEpoch(1),
    pacing: Pacing::Native,
    physical_mapping: true,
    allow_execute_late: false,
};

/// Maximum number of outstanding values on the generated route.
const LEASE_SLOTS: usize = 8;
/// Fixed lease policy selected for explicit platform assembly.
type Leases = EmbassyLeaseStorage<LEASE_SLOTS>;
/// Compiler-selected resources for this placement.
type Parts = generated::DeploymentParts<Leases>;

/// Supplies authored Source state for either placement.
fn source_state() -> components::Source {
    components::Source::default()
}

/// Give the sink exclusive ownership of the LED.
fn sink_state(pin: Peri<'static, PIN_14>) -> components::Sink {
    components::Sink::bind(Led(Output::new(pin, Level::Low)))
}

#[embassy_executor::main(
    executor = "embassy_rp::executor::Executor",
    entry = "cortex_m_rt::entry"
)]
async fn main(_spawner: Spawner) {
    let p = embassy_rp::init(Default::default());
    let mut status = Output::new(p.PIN_25, Level::Low);
    let parts = Parts::prepare(PROFILE).expect("compiled Pico deployment setup failed");
    let origin = Instant::now();
    #[cfg(feature = "dual")]
    let result = dual::run(parts, origin, p.CORE1, p.PIN_14).await;
    #[cfg(not(feature = "dual"))]
    let result = single::run(parts, origin, p.PIN_14).await;
    result.expect("Pico deployment failed");
    status.set_high();
    core::future::pending::<()>().await;
}

#[cfg(not(feature = "dual"))]
type Application = single::Application;
