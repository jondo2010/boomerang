//! Controlled storage stalls distinguish admission failure from delayed writes.
#![cfg(feature = "persistence")]
use anyhow::Result;
use boomerang_identity::{ObservationPoint, PortId};
use boomerang_replay::{
    evidence::{Completion, Event},
    streaming::*,
    PayloadCodec, Recording, Streams,
};
use boomerang_runtime::{sched::machine::Terminal, time::Tag};
use boomerang_runtime_types::image::PortIndex;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Barrier,
};

struct Sink {
    release: Arc<Barrier>,
    published: Arc<AtomicBool>,
    fail: bool,
    count: u64,
}
impl Writer for Sink {
    fn write(&mut self, _: Event<'_>) -> Result<()> {
        if self.count == 0 {
            self.release.wait();
            self.release.wait();
        }
        anyhow::ensure!(!self.fail, "device full");
        self.count += 1;
        Ok(())
    }
    fn publish(self: Box<Self>, end: &Completion) -> Result<u64> {
        assert_eq!(end.streams[0].count, self.count);
        self.published.store(true, Ordering::SeqCst);
        Ok(self.count)
    }
}

#[test]
fn saturation_and_writer_failure() -> Result<()> {
    for (policy, fail) in [
        (Overload::FailStop, false),
        (Overload::Continue, false),
        (Overload::Backpressure, false),
        (Overload::Backpressure, true),
    ] {
        let mut owner = Streams::default();
        owner.root("sensor", ("test", 1));
        let id = PortId::new("sensor/sample")?;
        let stream = owner.declare::<u32>(
            ObservationPoint::Publication(id.clone()),
            "sample",
            PayloadCodec::of::<u32>(),
        )?;
        let release = Arc::new(Barrier::new(2));
        let published = Arc::new(AtomicBool::new(false));
        let port = PortIndex::new(0);
        let release_sink = release.clone();
        let publish_sink = published.clone();
        let mut r = Recording::persistent()
            .capture(&stream)
            .buffer_bytes(256)
            .on_overload(policy)
            .write_to(Destination::new("test".into(), move |_| {
                Ok(Box::new(Sink {
                    release: release_sink,
                    published: publish_sink,
                    fail,
                    count: 0,
                }))
            }))
            .resolve(&owner, None, |_, _| Ok(()))?
            .bind(&[(id, port)].into())?;
        let woke = Arc::new(AtomicBool::new(false));
        let signal = woke.clone();
        r.start_streaming(move || {
            signal.store(true, Ordering::SeqCst);
        })?;
        let send = |r: &mut boomerang_replay::Recorder| r.capture_port(port, Tag::ZERO, &42u32);
        send(&mut r)?;
        release.wait();
        let result = if policy == Overload::Backpressure {
            // The writer still owns the first entry. A burst cannot fit until that write returns.
            let (done, waiting) = mpsc::channel();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let result = (1..1000).try_for_each(|_| send(&mut r));
                    done.send(result).unwrap();
                });
                let early = waiting.recv_timeout(std::time::Duration::from_millis(50));
                release.wait();
                assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
                waiting
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
            })
        } else {
            let result = (1..1000).try_for_each(|_| send(&mut r));
            release.wait();
            result
        };
        r.end(Terminal::Idle, Some(Tag::ZERO));
        let report = r.finish_streaming();
        let success = policy == Overload::Backpressure && !fail;
        assert_eq!(published.load(Ordering::SeqCst), success);
        if success {
            result?;
            let report = report?;
            assert_eq!(report.bytes, 1000);
            assert!(report.peak_queued_bytes <= 256);
        } else if policy == Overload::Continue {
            result?;
            assert!(report?.failure.is_some());
        } else {
            let error = report.unwrap_err().to_string();
            assert!(
                error.contains(if fail { "device full" } else { "queue full" }),
                "{error}"
            );
            assert!(woke.load(Ordering::SeqCst));
        }
    }
    Ok(())
}

#[test]
fn incomplete_termination_with_continue_never_publishes() -> Result<()> {
    let owner = Streams::default();
    let published = Arc::new(AtomicBool::new(false));
    let flag = published.clone();
    let mut recorder = Recording::persistent()
        .on_overload(Overload::Continue)
        .write_to(Destination::new("test".into(), move |_| {
            Ok(Box::new(Sink {
                release: Arc::new(Barrier::new(1)),
                published: flag,
                fail: false,
                count: 0,
            }))
        }))
        .resolve(&owner, None, |_, _| Ok(()))?
        .bind(&Default::default())?;
    recorder.start_streaming(|| panic!("continue must not interrupt execution"))?;
    recorder.reached_limit();
    recorder.end(Terminal::Idle, Some(Tag::ZERO));
    let report = recorder.finish_streaming()?;
    assert!(report.failure.unwrap().contains("verification limit"));
    assert!(!published.load(Ordering::SeqCst));
    Ok(())
}
