//! Check the same occurrence identities with live and generated bindings.
use tracing_bounded::{BoundedSubscriber, Config, Value};

pub fn capture<T>(run: impl FnOnce() -> T) -> T {
    let (subscriber, capture) = BoundedSubscriber::new(Config {
        level: tracing::level_filters::LevelFilter::TRACE,
        records: 256,
        targets: &["boomerang::runtime", "boomerang::reaction"],
        ..Default::default()
    })
    .unwrap();
    let _producer = capture.prepare_current_thread().unwrap();
    let result = tracing::subscriber::with_default(subscriber, run);
    let records = capture.snapshot();
    assert_eq!(capture.loss().unsupported_value.value, 0);
    assert_eq!(capture.loss().overwritten_records.value, 0);
    let mut scheduled = std::collections::BTreeMap::new();
    let mut delivered = Vec::new();
    for record in &records {
        let field = |name: &str| {
            record
                .fields
                .iter()
                .find(|f| f.name == name)
                .map(|f| &f.value)
        };
        let Some(Value::Str(event)) = field("event") else {
            continue;
        };
        if !matches!(event.as_str(), "admission" | "delivery") {
            continue;
        }
        let Some(Value::U64(id)) = field("sequence") else {
            continue;
        };
        if event == "admission" && field("origin") == Some(&Value::Str("logical".into())) {
            assert!(scheduled
                .insert(
                    id,
                    (field("key"), field("tag_offset_ns"), field("tag_microstep"))
                )
                .is_none());
        } else if event == "delivery" {
            if let Some(expected) = scheduled.remove(id) {
                assert_eq!(
                    expected,
                    (field("key"), field("tag_offset_ns"), field("tag_microstep"))
                );
                let Some(Value::U64(step)) = field("tag_microstep") else {
                    panic!("missing microstep")
                };
                delivered.push(*step);
            }
        }
    }
    assert!(scheduled.is_empty());
    assert_eq!(delivered, [1, 1, 2, 2, 3, 0, 0, 0, 0]);
    result
}
