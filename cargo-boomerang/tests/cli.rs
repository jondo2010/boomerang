use std::process::Command;

#[test]
fn legacy_pipeline_subcommands_are_unrecognized() {
    let mut diagnostics = Vec::new();
    for subcommand in ["build", "check", "run", "compare"] {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"))
            .args(["boomerang", subcommand])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "{subcommand} unexpectedly succeeded"
        );
        if !stderr.contains(&format!("unrecognized subcommand '{subcommand}'")) {
            diagnostics.push(format!("{subcommand}: {stderr}"));
        }
    }
    assert!(diagnostics.is_empty(), "{}", diagnostics.join("\n"));
}

#[test]
fn help_directs_applications_to_ordinary_cargo() {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"))
        .args(["boomerang", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ordinary Cargo commands"), "{stdout}");
    assert_eq!(
        stdout.split_whitespace().any(|word| word == "replay"),
        cfg!(feature = "compare"),
        "{stdout}"
    );
    assert!(stdout.contains("monitor"), "{stdout}");
}

#[test]
fn resource_help_exposes_cargo_selection_and_existing_artifact_inspection() {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"))
        .args(["boomerang", "resources", "--help"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let help = String::from_utf8_lossy(&output.stdout);
    for option in [
        "--manifest-path",
        "--package",
        "--bin",
        "--target",
        "--profile",
        "--features",
        "--artifact",
    ] {
        assert!(help.contains(option), "missing {option}: {help}");
    }
}

#[cfg(feature = "compare")]
#[test]
fn replay_help_lists_both_recording_tools() {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-boomerang"))
        .args(["boomerang", "replay", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    for name in ["inspect", "compare"] {
        assert!(help.split_whitespace().any(|word| word == name), "{help}");
    }
}
