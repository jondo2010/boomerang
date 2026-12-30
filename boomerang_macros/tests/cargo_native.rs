use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

fn check(args: &[&str]) -> Output {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = "../target/facet-fixtures";
    let fixture = root.join("tests/fixtures/authoring");
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .arg("check")
        .args(["--quiet", "--manifest-path"])
        .arg(fixture.join("Cargo.toml"))
        .args(args)
        .env("CARGO_TARGET_DIR", root.join(target))
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTDOCFLAGS")
        .env_remove("CARGO_ENCODED_RUSTDOCFLAGS");
    let output = cargo.output().expect("Cargo starts");
    let _ = fs::remove_file(fixture.join("Cargo.lock"));
    output
}
fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
fn failure(args: &[&str]) -> String {
    let output = check(args);
    assert!(
        !output.status.success(),
        "invalid authoring fixture unexpectedly succeeded"
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn authoring_preserves_aliases_and_rejects_invalid_signatures() {
    success(check(&[]));
    let bindings = failure(&["--features", "static-errors"]);
    // Check the original source lines. A diagnostic on the enclosing impl is insufficient.
    for (source, reason) in [
        ("unsupported: rx::Output<NoSchema>", "stable schema"),
        ("fn wrong_input(", "incompatible payload"),
        (
            "#[reset(Foreign::Ready)]",
            "expected `Local`, found `Foreign`",
        ),
        ("fn ambiguous(", "cannot infer a unique resource"),
        ("fn typo(", "no resource matches"),
        ("fn direction(", "no resource matches"),
        ("fn payload(", "incompatible payload"),
        ("fn inactive(", "select an activation source"),
        ("#[reaction(unknown)]", "no resource matches"),
        (
            "#[reactor(interface = ())]",
            "omit interface = ... when declaring inline ports",
        ),
        ("#[children(scale: Gain)]", "expected `u32`"),
        ("#[resources(start: rx::Once)]", "Default"),
    ] {
        assert!(
            bindings
                .split("error[")
                .any(|diagnostic| diagnostic.contains(source) && diagnostic.contains(reason)),
            "{bindings}"
        );
    }
    let errors = failure(&["--features", "multiple-errors"]);
    assert!(
        errors.contains("expected &self or &mut self")
            && errors.contains("expected a resource path"),
        "{errors}"
    );
    for (feature, diagnostic) in [
        ("unrelated-type", "Param"),
        ("bad-return", "ReactionReturn"),
        ("bad-effect", "EffectReturn"),
        ("escape", "escapes"),
        ("transfer", "Send"),
        ("conflicting", "conflicting bindings"),
        ("missing-handler", "unknown deadline handler"),
        ("invalid-path", "expected a resource path"),
        ("invalid-init", "expected one configuration argument"),
        ("duplicate", "duplicate #[priority]"),
        ("owned-self", "expected &self or &mut self"),
    ] {
        let error = failure(&["--features", feature]);
        assert!(
            error.contains(diagnostic) && error.replace('\\', "/").contains("src/lib.rs:"),
            "{feature}: {error}"
        );
    }
}
