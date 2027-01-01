//! Exercise an initializer through the generated native transport and scheduler.
#[path = "../src/physical.rs"]
mod physical;
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/physical.rs"));
}

use boomerang_runtime::{
    execution::{
        application::Steppable,
        setup::{ExecutionProfile, Pacing},
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::ActionIndex;
use std::sync::{atomic::Ordering, Mutex};

/// Single-slot transport shared with the hardware producer.
static QUEUE: Mutex<(ExecutionEpoch, Option<(ActionIndex, u32)>)> =
    Mutex::new((ExecutionEpoch(7), None));

/// Reject stale handles and return payloads on contention or overflow.
fn enqueue(epoch: ExecutionEpoch, action: ActionIndex, value: u32) -> Result<(), u32> {
    let mut queue = QUEUE.try_lock().map_err(|_| value)?;
    if queue.0 != epoch || queue.1.is_some() {
        return Err(value);
    }
    queue.1 = Some((action, value));
    Ok(())
}

#[test]
fn generated_sender_delivers_and_preserves_rejected_values() {
    let epoch = ExecutionEpoch(7);
    let mut app = generated::GeneratedApplication::new(
        ExecutionProfile {
            epoch,
            pacing: Pacing::Native,
            physical_mapping: true,
            allow_execute_late: false,
        },
        boomerang_hosted::NativeClock::new().bind(epoch),
    )
    .unwrap();
    let producer = physical::PRODUCER.lock().unwrap().take().unwrap();
    assert_eq!(producer.try_send(42), Ok(()));
    assert_eq!(producer.try_send(43), Err(43));
    let (action, value) = QUEUE.lock().unwrap().1.take().unwrap();
    assert_eq!(
        generated::E0_SCHEDULE
            .enclave()
            .action_triggers(action)
            .len(),
        1
    );
    app.submit_device_action_Device_2fsample(value).unwrap();
    for _ in 0..10 {
        app.step().unwrap();
        if physical::RECEIVED.load(Ordering::SeqCst) == 42 {
            break;
        }
    }
    assert_eq!(physical::RECEIVED.load(Ordering::SeqCst), 42);
    drop(app);
    QUEUE.lock().unwrap().0 = ExecutionEpoch(8);
    assert_eq!(producer.try_send(44), Err(44));
}
