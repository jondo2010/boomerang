//! Build a concrete application without executing it during resource inspection.
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    time::ExecutionEpoch,
};
use generated_runtime::{
    generated,
    layout_probe::{ProbeClock, ProbeSignal},
    Application,
};
fn main() {
    let _app = Application::with_platform(
        ExecutionProfile {
            epoch: ExecutionEpoch(1),
            pacing: Pacing::Logical,
            physical_mapping: false,
            allow_execute_late: false,
        },
        ProbeClock::new(),
        ProbeSignal::new(),
        generated::StateFactories::default(),
    );
}
