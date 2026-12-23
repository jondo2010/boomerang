//! Expected Source and Sink transcripts.
#![deny(clippy::missing_docs_in_private_items)]

/// Check the output without imposing an order on independent reactions at a common tag.
pub fn check_output(output: &str, enclaves: &[&str]) {
    let mut lines = output.lines();
    let shared = enclaves == ["implicit/host"];
    let sink = shared || enclaves.iter().any(|id| id.ends_with("/sink"));
    let audit = shared || enclaves.iter().any(|id| id.ends_with("/audit"));
    let marker = if cfg!(feature = "delayed") { 750 } else { 500 };
    for value in 1..=5 {
        let time = (value - 1) * 250;
        let line = format!("sink received {value} at {time} ms:0");
        let mut expected = vec![line; usize::from(sink) + usize::from(audit)];
        if audit && time == marker {
            expected.push(format!("sink received 42 at {marker} ms:0"));
        }
        let mut actual: Vec<_> = lines.by_ref().take(expected.len()).collect();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }
    for &name in enclaves {
        let count = match name.rsplit('/').next().unwrap() {
            "host" if shared => 11,
            "sink" => 5,
            "audit" => 6,
            _ => 0,
        };
        let expected = format!("{name}: Graceful ({count} committed effects)");
        assert_eq!(lines.next(), Some(expected.as_str()));
    }
    assert_eq!(lines.next(), None);
}
