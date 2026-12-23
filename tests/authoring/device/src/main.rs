#![no_std]
#![no_main]
use panic_halt as _;
use rx as api;
#[path = "../../shared/src/application.rs"]
pub mod application;
mod generated {
    include!(concat!(env!("OUT_DIR"), "/schedule.rs"));
}

#[cortex_m_rt::entry]
fn main() -> ! {
    let result = generated::run(generated::config());
    core::hint::black_box(result).unwrap();
    loop {
        cortex_m::asm::wfi();
    }
}
