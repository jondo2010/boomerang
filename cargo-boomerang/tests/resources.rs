//! Exercise real Cargo discovery and artifact inspection without target execution.
use std::{
    path::Path,
    process::{Command, Output},
};
#[allow(dead_code)]
#[path = "support/resource_artifact.rs"]
mod fixture;
use fixture::*;

#[test]
fn command_emits_failed_manifest_before_nonzero_exit() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("firmware.elf");
    let mut words = record();
    words[3] = 1;
    std::fs::write(&path, artifact(&words)).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"))
        .args(["boomerang", "resources", "--artifact"])
        .arg(&path)
        .args(["--flash", "0x10000000:256", "--ram", "0x20000000:256"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let manifest: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(manifest["passed"], false);
    assert_eq!(manifest["memory"]["flash_bytes"], 48);
    assert!(manifest["violations"][0]
        .as_str()
        .unwrap()
        .contains("state"));
}

#[test]
fn command_rejects_malformed_regions_and_options() {
    for arguments in [
        vec!["--flash", "0x1000"],
        vec!["--ram", "bad:4"],
        vec!["--typo"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"))
            .args(["boomerang", "resources"])
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

fn run(directory: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"));
    command
        .current_dir(directory)
        .args(["boomerang", "resources"])
        .args(args)
        .env("CARGO_TARGET_DIR", directory.join("custom-target"));
    command.output().unwrap()
}
fn package(directory: &Path, name: &str) {
    std::fs::create_dir_all(directory.join("src")).unwrap();
    std::fs::write(
        directory.join("Cargo.toml"),
        format!(
            r#"[package]
name = "{name}"
version = "0.0.0"
edition = "2021"
[features]
oversized = []
[profile.audit]
inherits = "release"
"#
        ),
    )
    .unwrap();
    let words = record();
    let marker = directory.join("executed");
    std::fs::write(
        directory.join("src/main.rs"),
        format!(
            r#"
#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,__bg_resources"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".boomerang.resources"))]
static RESOURCES: [u64; 43] = {{
    #[allow(unused_mut)]
    let mut words = {words:?};
    #[cfg(feature = "oversized")]
    {{ words[3] = 1; }}
    words
}};
fn main() {{ std::fs::write({marker:?}, "executed").unwrap(); }}
"#
        ),
    )
    .unwrap();
    std::fs::write(directory.join("build.rs"),r#"
fn main() {
    if std::env::var("CARGO_CFG_TARGET_VENDOR").unwrap() != "apple" {
        let path=std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("resources.x");
        std::fs::write(&path,"SECTIONS { .boomerang.resources 0 (INFO) : ALIGN(8) { KEEP(*(.boomerang.resources)) } } INSERT AFTER .text;").unwrap();
        println!("cargo:rustc-link-arg=-T{}",path.display());
    }
}
"#).unwrap();
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn discovery_builds_selected_profile_and_features_without_running_the_application() {
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), "discovery");
    let output = run(dir.path(), &["--release", "--offline"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["passed"], true);
    let output = run(
        dir.path(),
        &["--profile", "audit", "--features", "oversized", "--offline"],
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["passed"], false);
    assert!(report["violations"][0].as_str().unwrap().contains("state"));
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn explicit_artifacts_use_package_region_defaults_and_command_overrides() {
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), "mapped");
    let manifest = dir.path().join("Cargo.toml");
    let mut toml = std::fs::read_to_string(&manifest).unwrap();
    toml.push_str(
        r#"
[package.metadata.boomerang.resources]
flash = ["0x10000000:0x100"]
ram = ["0x20000000:0x100"]
"#,
    );
    std::fs::write(manifest, toml).unwrap();
    std::fs::write(dir.path().join("firmware.elf"), artifact(&record())).unwrap();
    let output = run(
        dir.path(),
        &[
            "--artifact",
            "firmware.elf",
            "--manifest-path",
            "Cargo.toml",
            "--offline",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["memory"]["flash_bytes"], 48);
    assert_eq!(report["memory"]["ram_bytes"], 48);
    let output = run(
        dir.path(),
        &[
            "--artifact",
            "firmware.elf",
            "--manifest-path",
            "Cargo.toml",
            "--ram",
            "0x20000000:16",
            "--offline",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["memory"]["regions"]["ram"].as_array().unwrap().len(),
        1
    );
    assert_eq!(report["memory"]["regions"]["ram"][0]["size"], 16);
    assert!(!dir.path().join("custom-target").exists());
}

#[test]
fn ambiguous_workspaces_and_binaries_require_explicit_selection() {
    let dir = tempfile::tempdir().unwrap();
    package(&dir.path().join("first"), "first");
    package(&dir.path().join("second"), "second");
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers=[\"first\",\"second\"]\nresolver=\"2\"\n",
    )
    .unwrap();
    let output = run(dir.path(), &["--offline"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--package"));
    std::fs::create_dir_all(dir.path().join("first/src/bin")).unwrap();
    std::fs::write(dir.path().join("first/src/bin/other.rs"), "fn main() {}\n").unwrap();
    let output = run(dir.path(), &["--package", "first", "--offline"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--bin"));
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        let output = run(
            dir.path(),
            &[
                "--manifest-path",
                "first/Cargo.toml",
                "--bin",
                "first",
                "--offline",
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn member_manifest_takes_precedence_over_workspace_root_package() {
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), "parent");
    package(&dir.path().join("child"), "child");
    let path = dir.path().join("Cargo.toml");
    let mut manifest = std::fs::read_to_string(&path).unwrap();
    manifest.push_str("\n[workspace]\nmembers=[\"child\"]\nresolver=\"2\"\n");
    std::fs::write(path, manifest).unwrap();
    let output = run(
        dir.path(),
        &[
            "--manifest-path",
            "child/Cargo.toml",
            "--bin",
            "child",
            "--offline",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn default_run_selects_one_binary_and_explicit_bin_overrides_it() {
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), "chosen");
    let path = dir.path().join("Cargo.toml");
    let manifest = std::fs::read_to_string(&path).unwrap().replace(
        "name = \"chosen\"",
        "name = \"chosen\"\ndefault-run = \"chosen\"",
    );
    std::fs::write(path, manifest).unwrap();
    std::fs::create_dir_all(dir.path().join("src/bin")).unwrap();
    std::fs::write(dir.path().join("src/bin/other.rs"), "fn main() {}\n").unwrap();
    let output = run(dir.path(), &["--offline"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run(dir.path(), &["--bin", "other", "--offline"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing Boomerang resource metadata"));
}
