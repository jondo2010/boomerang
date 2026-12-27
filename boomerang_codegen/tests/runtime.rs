//! Independent Cargo consumers validate generated applications and actual process execution.
#![deny(clippy::missing_docs_in_private_items)]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Invoke independent Cargo without inherited compiler-selection overrides.
fn consumer(root: &Path, operation: &str, features: Option<&str>, arguments: &[&str]) -> Output {
    consumer_fixture(root, "runtime", operation, features, arguments)
}

fn consumer_fixture(
    root: &Path,
    fixture: &str,
    operation: &str,
    features: Option<&str>,
    arguments: &[&str],
) -> Output {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(root.join("tests/fixtures").join(fixture))
        .args([operation, "--locked"])
        .env("CARGO_TARGET_DIR", root.join("../target/runtime-fixtures"));
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("BOOMERANG_")
            || matches!(
                name.as_ref(),
                "CARGO_BUILD_TARGET" | "RUSTC_WORKSPACE_WRAPPER"
            )
        {
            command.env_remove(key);
        }
    }
    if let Some(features) = features {
        command.args(["--features", features]);
    }
    command
        .args(arguments)
        .output()
        .expect("independent Cargo consumer")
}

/// Execute generated storage, setup, cleanup, admission, and ownership checks.
#[test]
fn generated_portable_storage_and_callbacks_preserve_ownership() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for features in [
        None,
        Some("reset-case"),
        Some("hosted-case"),
        Some("release-case"),
    ] {
        let output = consumer(&root, "test", features, &["--lib"]);
        assert!(
            output.status.success(),
            "fixture {features:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
    }
}

/// Verify generated frame splitting and hosted registration in isolated consumer processes.
#[test]
fn generated_frames_and_parallel_registration_preserve_disjoint_borrows() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = consumer(
        &root,
        "test",
        Some("batch-case"),
        &[
            "--test",
            "invocation_borrows",
            "--test",
            "inferred_parallel",
        ],
    );
    assert!(
        output.status.success(),
        "generated invocation borrows\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .matches("1 passed; 0 failed")
            .count(),
        2
    );
}

/// Exercise injected state, validation, and retained signals through the public application boundary.
#[test]
fn generated_public_application_accepts_platform_services() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = consumer(&root, "test", None, &["--test", "public_application"]);
    assert!(
        output.status.success(),
        "generated public application\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("4 passed; 0 failed"));
}

/// Execute authored callbacks in actual operating-system processes.
#[test]
fn authored_application_processes_are_reachable() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for (features, semantic) in [
        (None, "connected"),
        (Some("timer-case"), "periodic"),
        (Some("modal-case"), "modal-reset"),
        (Some("history-case"), "history"),
        (Some("deadline-case"), "deadline"),
        (Some("hosted-case"), "native"),
        (Some("reset-case"), "reset-ownership"),
    ] {
        let output = consumer(&root, "run", features, &["--", "trace"]);
        assert!(
            output.status.success(),
            "{semantic}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(&format!("PROCESS_OK {semantic} terminal=Graceful")));
        assert!(stdout.contains("ALLOC setup=0 steady=0"));
        assert!(!stdout.contains("RESOURCE "));
        if semantic == "native" {
            assert!(stdout.contains("NATIVE input=33 commitments=1 paced=true"));
        }
    }
    let output = consumer(&root, "run", None, &["--", "invalid-profile"]);
    assert_eq!(output.status.code(), Some(23));
    assert!(String::from_utf8_lossy(&output.stderr).contains("initializers=0"));
    let failed = consumer(&root, "run", Some("hosted-case"), &["--", "failure"]);
    assert_eq!(failed.status.code(), Some(24));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("PROCESS_FAILED terminal=Failed commitments=1 initializers=1 payload_drops=2 setup=0 steady=0"));
}

/// Generated composition executes through application-owned native assembly with move-only route values.
#[test]
fn generated_local_deployment_preserves_startup_timing_and_failure_contracts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for (features, filter, tests) in [
        (None, None, 5),
        (Some("delayed"), None, 5),
        (Some("physical-route"), Some("generated_startup"), 1),
        (Some("route-less"), None, 1),
        (Some("fanout"), Some("generated_fanout"), 1),
        (Some("single-enclave"), None, 2),
    ] {
        let mut arguments = vec!["--lib"];
        arguments.extend(filter);
        let output = consumer_fixture(&root, "runtime-multi", "test", features, &arguments);
        assert!(
            output.status.success(),
            "multi {features:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("{tests} passed; 0 failed"))
        );
    }
}

/// Generated constructors reject early initialization without the runtime's borrowed context.
#[test]
fn generated_initialization_requires_runtime_context() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let temporary = tempfile::tempdir().unwrap();
    let fixture = root.join("tests/fixtures/runtime-multi");
    let hosted = root.join("../boomerang_hosted");
    let runtime = root.join("../boomerang_runtime");
    let manifest = format!(
        r#"[package]
name = "initialization-contract"
version = "0.0.0"
edition = "2021"
[dependencies]
generated-runtime-multi = {{ path = {fixture:?}, features = ["route-less"] }}
boomerang_hosted = {{ path = {hosted:?} }}
boomerang_runtime = {{ path = {runtime:?} }}
[workspace]
"#
    );
    std::fs::write(temporary.path().join("Cargo.toml"), manifest).unwrap();
    let binaries = temporary.path().join("src/bin");
    std::fs::create_dir_all(&binaries).unwrap();
    let prelude = r#"
use boomerang_runtime::execution::deployment::PrepareDeployment;
use boomerang_hosted::{BindingSetup, DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing}, time::ExecutionEpoch,
};
use generated_runtime_multi::generated;
fn main() {
    let profile = ExecutionProfile {
        epoch: ExecutionEpoch(73), pacing: Pacing::Logical,
        physical_mapping: true, allow_execute_late: false,
    };
"#;
    for (name, body, accepted) in [
        (
            "early",
            r#"
    let parts = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    runner.add_with_binding_setup(
        parts.sink.execution_resources, NativeClock::new().bind(profile.epoch),
        BindingSetup::prepare_resources(move |_| {
            Ok(parts.sink.binding_resources.initialize(Default::default()))
        }).initialize_bindings(|_, bindings| Ok(bindings)),
    ).unwrap();
"#,
            false,
        ),
        (
            "shortcut",
            r#"
    let _bindings = generated::sink::ApplicationBindings::new(profile.epoch, Default::default());
"#,
            false,
        ),
        (
            "forged",
            r#"
    let _context = boomerang_runtime::execution::application::InitializationContext {
        epoch: profile.epoch,
    };
"#,
            false,
        ),
        (
            "escaped",
            r#"
    let parts = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    let mut escaped = None;
    let _ = parts.sink.execution_resources.initialize(
        NativeClock::new().bind(profile.epoch),
        boomerang_runtime::execution::failure::DeterministicSignal::default(),
        |initialization| {
            escaped = Some(initialization);
            generated::sink::ApplicationBindings::new(initialization, Default::default())
        },
    );
    let _ = escaped;
"#,
            false,
        ),
        (
            "validated",
            r#"
    let parts = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    runner.add_with_binding_setup(
        parts.sink.execution_resources, NativeClock::new().bind(profile.epoch),
        BindingSetup::prepare_resources(move |_| Ok(parts.sink.binding_resources))
            .initialize_bindings(|context, resources| {
                Ok(resources.initialize(context.initialization(), Default::default()))
            }),
    ).unwrap();
"#,
            true,
        ),
    ] {
        std::fs::write(
            binaries.join(format!("{name}.rs")),
            format!("{prelude}{body}\n}}\n"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO"))
            .current_dir(temporary.path())
            .args(["check", "--offline", "--bin", name])
            .env("CARGO_TARGET_DIR", root.join("../target/runtime-fixtures"))
            .output()
            .unwrap();
        let diagnostics = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), accepted, "{name}: {diagnostics}");
        if !accepted {
            let expected = if name == "escaped" {
                "escapes"
            } else {
                "InitializationContext"
            };
            assert!(diagnostics.contains(expected), "{name}: {diagnostics}");
        }
    }
}

/// Reject incompatible exports in the generated consumer before execution.
#[test]
fn generated_binding_contracts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (feature, diagnostic) in [
        ("missing-export", "reaction_Node_2fstart"),
        ("wrong-type", "this function takes 1 argument"),
        ("fingerprint-mismatch", "descriptor fingerprint mismatch"),
        ("abi-mismatch", "portable callback ABI mismatch"),
    ] {
        let output = consumer(root, "check", Some(feature), &["--lib"]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && errors.contains(diagnostic),
            "{feature}: {errors}"
        );
    }
}

/// Verify that the independent executable connects each scenario to the correct entry point.
#[test]
fn deployment_processes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (features, case, expected) in [
        (None, "trace", "trace startup_barrier=true native=33 routes=3 joined=2 payload_drops=3 microsteps=true"),
        (Some("delayed"), "trace", "trace startup_barrier=true native=33 routes=2 joined=2 payload_drops=2 microsteps=false"),
        (Some("physical-route"), "trace", "trace startup_barrier=true native=33 routes=2 joined=2 payload_drops=2 microsteps=false"),
        (Some("route-less"), "route-less", "route_less joined=2 lease_capacity=0"),
        (None, "dependency-failure", "dependency_failure received=0 joined=2"),
        (None, "capacity-failure", "capacity_failure staged=1 retired=1"),
        (None, "physical-failure", "physical_failure pending=true interrupted=true"),
        (None, "rejected-setup", "rejected_setup factories=0"),
    ] {
        let output = consumer_fixture(root, "runtime-multi", "run", features, &["--", case]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let marker = format!("MULTI_OK {expected}");
        assert!(output.status.success() && stdout.lines().any(|line|line==marker), "{case}: {stdout} {}", String::from_utf8_lossy(&output.stderr));
    }
}
