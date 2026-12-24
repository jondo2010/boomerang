//! Inspect resolved target dependencies. Build scripts and procedural macros run on the host.
use std::{path::Path, process::Command};

fn check(fixture: &str, features: &str, hosted: bool) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let directory = root.join(fixture);
    let contracts = fixture.starts_with("boomerang_runtime_types/");
    let mut tree = Command::new(env!("CARGO"));
    tree.current_dir(&directory).args([
        "tree",
        "--edges",
        "normal,no-proc-macro",
        "--prefix",
        "none",
        "--format",
        "{p}|{f}",
        "--features",
        features,
        "--color",
        "never",
    ]);
    if fixture.starts_with("boomerang_codegen/") {
        tree.arg("--locked");
    }
    let output = tree.output().unwrap();
    assert!(
        output.status.success(),
        "{tree:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let graph = String::from_utf8(output.stdout).unwrap();
    let mut scheduler = false;
    let mut images = false;
    for line in graph.lines().skip(1) {
        let (package, enabled) = line.split_once('|').unwrap();
        let name = package.split_whitespace().next().unwrap();
        match name {
            "boomerang_runtime" if !contracts => scheduler = true,
            "boomerang_runtime_types" => images = true,
            "boomerang_tinymap" | "serde" | "serde_core" | "thiserror" | "stable_deref_trait" => (),
            "boomerang_hosted" | "fixedbitset" | "concurrent-queue" | "crossbeam-channel"
            | "crossbeam-utils"
                if hosted => {}
            _ => panic!("{fixture} [{features}] unexpected target dependency {line}"),
        }
        if matches!(name, "boomerang_runtime" | "boomerang_runtime_types") {
            assert!(
                package.ends_with(&format!("({})", root.join(name).display())),
                "{line}"
            );
        }
        if !hosted {
            for feature in enabled.trim_end_matches(" (*)").split(',') {
                assert!(
                    !matches!(
                        feature,
                        "std"
                            | "alloc"
                            | "hosted"
                            | "hosted-storage"
                            | "telemetry"
                            | "hosted-observation"
                    ),
                    "{fixture}: {line}"
                );
            }
        }
    }
    assert!(images && scheduler != contracts, "{fixture}: {graph}");
}

#[test]
fn portable_contracts_and_execution() {
    for features in ["", "serde"] {
        check(
            "boomerang_runtime_types/tests/fixtures/no-std",
            features,
            false,
        );
    }
    for features in ["", "deferred-effects"] {
        check("boomerang_runtime/tests/fixtures/no-std", features, false);
    }
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let runtime = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "boomerang_runtime")
        .unwrap();
    assert_eq!(runtime["features"]["default"], serde_json::json!([]));
}

#[test]
fn generated_target_dependencies() {
    for features in [
        "",
        "timer-case",
        "modal-case",
        "history-case",
        "deadline-case",
        "reset-case",
        "hosted-case",
    ] {
        check(
            "boomerang_codegen/tests/fixtures/runtime",
            features,
            features == "hosted-case",
        );
    }
    for features in ["", "delayed", "physical-route", "route-less"] {
        check(
            "boomerang_codegen/tests/fixtures/runtime-multi",
            features,
            true,
        );
    }
}
