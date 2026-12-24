//! Verify the compiler-to-inspector record contract through real generated applications.
#![cfg(any(target_os = "linux", target_vendor = "apple"))]
use std::{path::PathBuf, process::Command};

#[test]
fn generated_layouts_compile_before_cargo_tooling_enforces_budgets() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let fixture = root.join("boomerang_codegen/tests/fixtures/runtime");
    for (feature, violation) in [
        ("layout-probe", None),
        ("oversized-state", Some("state")),
        ("oversized-payload", Some("payload")),
        ("oversized-clock", Some("scratch")),
        ("oversized-signal", Some("scratch")),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"));
        command
            .current_dir(&fixture)
            .args([
                "boomerang",
                "resources",
                "--locked",
                "--bin",
                "layout-probe",
                "--features",
                feature,
            ])
            .env(
                "CARGO_TARGET_DIR",
                root.join("target/cargo-resource-fixtures"),
            );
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
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(if violation.is_some() { 1 } else { 0 }),
            "{feature}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let manifest: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(manifest["passed"], violation.is_none());
        if let Some(name) = violation {
            assert!(manifest["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().unwrap().contains(name)));
        }
    }
}
