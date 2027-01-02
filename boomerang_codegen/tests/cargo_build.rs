#![cfg(feature = "cargo-build")]
mod common;
use boomerang_codegen::{cargo_build::CargoBuild, *};
use common::*;
use std::{collections::BTreeMap, fs};

#[test]
fn portable_publication_requires_complete_target_context() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = CargoBuild::from_values(&BTreeMap::from([
        ("TARGET".into(), "x86_64-unknown-linux-gnu".into()),
        ("OUT_DIR".into(), dir.path().to_str().unwrap().into()),
        ("CARGO_CFG_TARGET_FEATURE".into(), "sse,sse2".into()),
    ]))
    .unwrap();
    let error = adapter
        .compile_portable(ready(), PortableOptions::default(), &mut Vec::new())
        .unwrap_err();
    assert_eq!(error.diagnostic.code, DiagnosticCode::TargetMismatch);
    let adapter = CargoBuild::from_context(dir.path(), target()).unwrap();
    let path = adapter
        .compile_portable(ready(), PortableOptions::default(), &mut Vec::new())
        .unwrap();
    assert!(fs::read_to_string(path)
        .unwrap()
        .contains("boomerang_runtime"));
}

#[test]
fn publication_is_atomic_unchanged_and_failure_invalidates_only_owned_output() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("unrelated"), "keep").unwrap();
    let adapter = CargoBuild::from_context(dir.path(), target()).unwrap();
    let path = adapter.compile(ready(), &mut Vec::new()).unwrap();
    let old_time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old_time))
        .unwrap();
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    let source = fs::read(&path).unwrap();
    adapter.compile(ready(), &mut Vec::new()).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), source);
    let changed = || {
        let mut request = compilation();
        register(
            &mut request,
            "changed",
            "crate::changed::__boomerang::payload",
        );
        select(&mut request, "first", "changed");
        select(&mut request, "second", "changed");
        request
    };
    let expected_changed = changed().compile().unwrap().source;
    adapter.compile(changed(), &mut Vec::new()).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), expected_changed);
    assert_ne!(fs::read(&path).unwrap(), source);
    let leftover = dir.path().join(".boomerang-interrupted");
    fs::write(&leftover, "incomplete").unwrap();
    adapter.compile(ready(), &mut Vec::new()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), source);
    assert!(adapter.compile(compilation(), &mut Vec::new()).is_err());
    assert!(
        !path.exists(),
        "failed generation must invalidate stale success"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("unrelated")).unwrap(),
        "keep"
    );
    adapter.compile(ready(), &mut Vec::new()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), source);
}
#[test]
fn declared_files_environment_and_target_cfg_emit_valid_directives() {
    let dir = tempfile::tempdir().unwrap();
    let values = BTreeMap::from([
        ("TARGET".into(), "x86_64-unknown-linux-gnu".into()),
        ("OUT_DIR".into(), dir.path().to_str().unwrap().into()),
        ("CARGO_CFG_TARGET_ARCH".into(), "x86_64".into()),
        ("CARGO_CFG_TARGET_FEATURE".into(), "sse,sse2".into()),
    ]);
    let mut adapter = CargoBuild::from_values(&values).unwrap();
    assert_eq!(adapter.target().cfg()["CARGO_CFG_TARGET_ARCH"], "x86_64");
    adapter.track_file("declaration.rs").unwrap();
    adapter.track_env("APP_VARIANT").unwrap();
    let mut c = Compilation::new(
        topology(),
        configuration(),
        boomerang_builder::compiler::FederateId::new("local").unwrap(),
        adapter.target().clone(),
    );
    register(
        &mut c,
        "controller",
        "crate::controller::__boomerang::payload",
    );
    select(&mut c, "first", "controller");
    select(&mut c, "second", "controller");
    let mut directives = Vec::new();
    adapter.compile(c, &mut directives).unwrap();
    let lines = String::from_utf8(directives).unwrap();
    for expected in [
        "cargo:rerun-if-changed=declaration.rs",
        "cargo:rerun-if-env-changed=APP_VARIANT",
        "cargo:rerun-if-env-changed=TARGET",
        "cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH",
        "cargo:rerun-if-env-changed=CARGO_CFG_TARGET_FEATURE",
    ] {
        assert!(lines.lines().any(|l| l == expected), "{expected}: {lines}");
    }
}
#[test]
fn missing_context_and_directive_injection_are_rejected() {
    assert_eq!(
        CargoBuild::from_values(&BTreeMap::new())
            .unwrap_err()
            .diagnostic
            .code,
        DiagnosticCode::MissingTarget
    );
    let dir = tempfile::tempdir().unwrap();
    let mut adapter = CargoBuild::from_context(dir.path(), target()).unwrap();
    for bad in ["X\ncargo:rustc-link-lib=bad", "X=bad", "", "X\rY"] {
        assert!(adapter.track_env(bad).is_err());
    }
    for bad in ["foo\ncargo:rustc-cfg=bad", "foo\rbar", ""] {
        assert!(adapter.track_file(bad).is_err());
    }
    for bad in [
        "",
        ".rs",
        "../app.rs",
        "/app.rs",
        r"dir\app.rs",
        "C:app.rs",
        "app.x",
        "a\nb.rs",
    ] {
        assert!(adapter.output_file(bad).is_err(), "{bad:?}");
    }
    let wrong = Compilation::new(
        topology(),
        configuration(),
        boomerang_builder::compiler::FederateId::new("local").unwrap(),
        TargetContext::new("aarch64-unknown-linux-gnu").unwrap(),
    );
    let output = adapter.compile(ready(), &mut Vec::new()).unwrap();
    assert_eq!(
        adapter
            .compile(wrong, &mut Vec::new())
            .unwrap_err()
            .diagnostic
            .code,
        DiagnosticCode::TargetMismatch
    );
    assert!(!output.exists());
}
#[cfg(unix)]
#[test]
fn owned_output_never_follows_an_escaping_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let external = tempfile::NamedTempFile::new().unwrap();
    fs::write(external.path(), "untouched").unwrap();
    std::os::unix::fs::symlink(external.path(), dir.path().join("boomerang.rs")).unwrap();
    let adapter = CargoBuild::from_context(dir.path(), target()).unwrap();
    adapter.compile(ready(), &mut Vec::new()).unwrap();
    assert_eq!(fs::read_to_string(external.path()).unwrap(), "untouched");
    assert!(!fs::symlink_metadata(dir.path().join("boomerang.rs"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[path = "common/coordination.rs"]
mod coordination_fixture;

#[test]
fn coordination_publication_preserves_bytes_directives_and_invalidates_stale_output() {
    let inputs = || coordination_fixture::inputs(1, 0, "postcard", false);
    let dir = tempfile::tempdir().unwrap();
    let mut adapter = CargoBuild::from_context(
        dir.path(),
        TargetContext::new("aarch64-apple-darwin").unwrap(),
    )
    .unwrap();
    adapter.track_file("topology.rs").unwrap();
    adapter.track_env("APP_VARIANT").unwrap();
    fs::write(dir.path().join("unrelated"), "keep").unwrap();
    let mut directives = Vec::new();
    let path = adapter
        .compile_coordination(inputs(), &mut directives)
        .unwrap();
    assert_eq!(path, dir.path().join("boomerang.rs"));
    let source = fs::read(&path).unwrap();
    let old_time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old_time))
        .unwrap();
    adapter
        .compile_coordination(inputs(), &mut Vec::new())
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old_time);
    assert_eq!(fs::read(&path).unwrap(), source);
    let lines = String::from_utf8(directives).unwrap();
    for expected in [
        "cargo:rerun-if-changed=topology.rs",
        "cargo:rerun-if-env-changed=APP_VARIANT",
        "cargo:rerun-if-env-changed=TARGET",
    ] {
        assert!(lines.lines().any(|line| line == expected));
    }
    adapter
        .compile_coordination(
            coordination_fixture::inputs(1, 1, "postcard", false),
            &mut Vec::new(),
        )
        .unwrap();
    assert_ne!(fs::read(&path).unwrap(), source);
    let mut invalid = inputs();
    invalid.bindings.clear();
    assert!(adapter
        .compile_coordination(invalid, &mut Vec::new())
        .is_err());
    assert!(!path.exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("unrelated")).unwrap(),
        "keep"
    );
    adapter
        .compile_coordination(inputs(), &mut Vec::new())
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), source);
    assert!(fs::read_dir(dir.path()).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".boomerang-")));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let mut invalid = inputs();
    invalid.bindings.clear();
    let error = adapter
        .compile_coordination(invalid, &mut Vec::new())
        .unwrap_err();
    assert_eq!(error.diagnostic.stage, Stage::Publish);
    assert_eq!(error.diagnostic.code, DiagnosticCode::Io);
    assert!(error
        .to_string()
        .contains("stale output could not be removed"));
}

#[test]
fn unsupported_native_capabilities_invalidate_member_and_coordinator_publication() {
    for (codec, transport) in [
        ("unsupported-codec", "tcp"),
        ("postcard", "unsupported-transport"),
    ] {
        for coordinator in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let adapter = CargoBuild::from_context(dir.path(), target()).unwrap();
            let path = dir.path().join("boomerang.rs");
            fs::write(&path, "stale success").unwrap();
            fs::write(dir.path().join("unrelated"), "keep").unwrap();
            let invalid = coordination_fixture::with_capabilities(codec, transport);
            let error = if coordinator {
                adapter
                    .compile_coordination(invalid, &mut Vec::new())
                    .unwrap_err()
            } else {
                adapter
                    .compile(
                        coordination_fixture::selected(invalid, "a"),
                        &mut Vec::new(),
                    )
                    .unwrap_err()
            };
            assert_eq!(error.diagnostic.stage, Stage::Render);
            assert!(error.to_string().contains("a-to-b"));
            assert!(
                !path.exists(),
                "unsupported capabilities retained stale source"
            );
            assert_eq!(
                fs::read_to_string(dir.path().join("unrelated")).unwrap(),
                "keep"
            );
        }
    }
}

#[test]
fn metadata_publication_removes_stale_owned_linker_output() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = CargoBuild::from_context(dir.path(), target()).unwrap();
    let selected = || {
        ready()
            .with_resource_manifest("crate::Application")
            .unwrap()
    };
    let mut directives = Vec::new();
    let source = adapter
        .compile_portable(selected(), PortableOptions::default(), &mut directives)
        .unwrap();
    let linker = dir.path().join("boomerang-resources.x");
    assert!(linker.is_file());
    // A failed sibling build must invalidate only its own source and linker fragment.
    let sibling = adapter.output_file("sensor.rs").unwrap();
    let sibling_source = sibling
        .compile_portable(selected(), PortableOptions::default(), &mut Vec::new())
        .unwrap();
    assert_eq!(sibling_source, dir.path().join("sensor.rs"));
    let sibling_linker = dir.path().join("sensor-resources.x");
    assert!(sibling_linker.is_file());
    assert!(sibling
        .compile_portable(compilation(), PortableOptions::default(), &mut Vec::new())
        .is_err());
    assert!(!sibling_source.exists());
    assert!(!sibling_linker.exists());
    assert!(source.is_file());
    assert!(linker.is_file());
    assert!(String::from_utf8(directives)
        .unwrap()
        .contains(&format!("cargo:rustc-link-arg=-T{}", linker.display())));
    let old_time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    fs::File::options()
        .write(true)
        .open(&linker)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old_time))
        .unwrap();
    adapter
        .compile_portable(selected(), PortableOptions::default(), &mut Vec::new())
        .unwrap();
    assert_eq!(fs::metadata(&linker).unwrap().modified().unwrap(), old_time);
    adapter
        .compile_portable(ready(), PortableOptions::default(), &mut Vec::new())
        .unwrap();
    assert!(!linker.exists());
    adapter
        .compile_portable(selected(), PortableOptions::default(), &mut Vec::new())
        .unwrap();
    assert!(adapter
        .compile_portable(compilation(), PortableOptions::default(), &mut Vec::new())
        .is_err());
    assert!(!source.exists());
    assert!(!linker.exists());
}

#[test]
fn typed_publication_requires_the_original_graph_and_placement(
) -> Result<(), Box<dyn std::error::Error>> {
    use boomerang_builder::compiler::*;
    let mut graph = ApplicationTopologyBuilder::new("app")?;
    let first = controller::definition()
        .install(&mut graph, "first", None)?
        .0;
    let graph = graph.finish()?;
    let plan = PlacementBuilder::local(&graph)?;
    let host = plan.local_member().unwrap();
    let mut other = PlacementBuilder::new(&graph);
    let foreign = other.federate("host")?;
    let mut other_graph = ApplicationTopologyBuilder::new("app")?;
    let other_first = controller::definition()
        .install(&mut other_graph, "first", None)?
        .0;
    let wrong = PlacementBuilder::local(&other_graph.finish()?)?;
    let mut app = CodegenInput::new(graph);
    let implementation = ImplementationId::new("control")?;
    app.register(
        implementation.clone(),
        controller::__boomerang::metadata::descriptor(),
        PayloadExports::new("crate::controller::__boomerang::payload")?,
    )?;
    assert!(app
        .select_instance(&other_first, implementation.clone())
        .is_err());
    app.select_instance(&first, implementation)?;
    let options = PortableOptions::default();
    let target = target();
    assert!(app
        .compile_deployment(&wrong, target.triple(), &options)
        .is_err());
    let compiled = app.compile_deployment(&plan, target.triple(), &options)?;
    let dir = tempfile::tempdir()?;
    let cargo = CargoBuild::from_context(dir.path(), target)?;
    let path = cargo.generate_federate(&compiled, &host, &mut Vec::new())?;
    assert_eq!(path, dir.path().join("member-host.rs"));
    assert!(compiled.generate_federate("host", cargo.target()).is_err());
    let saved = fs::read(&path)?;
    assert!(cargo
        .generate_federate(&compiled, &foreign, &mut Vec::new())
        .is_err());
    assert_eq!(fs::read(path)?, saved);
    Ok(())
}

#[test]
fn member_target_selects_exports_before_explicit_overrides_are_checked(
) -> Result<(), Box<dyn std::error::Error>> {
    use boomerang_builder::compiler::*;
    let device = TargetTriple::new("thumbv8m.main-none-eabihf")?;
    let host = TargetTriple::new("x86_64-unknown-linux-gnu")?;
    let application = || -> Result<_, Box<dyn std::error::Error>> {
        let mut graph = ApplicationTopologyBuilder::new("selection")?;
        let instance = controller::definition()
            .install(&mut graph, "first", None)?
            .0;
        let graph = graph.finish()?;
        let mut builder = PlacementBuilder::new(&graph);
        let member = builder.federate("device")?;
        builder.target(&member, device.clone())?;
        builder.assign(&instance, &member)?;
        let plan = builder.finish()?;
        Ok((CodegenInput::new(graph), instance, member, plan))
    };
    let options = PortableOptions::default();
    let (mut unavailable, instance, _, plan) = application()?;
    let native = ImplementationId::new("native")?;
    unavailable.register_for_target(
        native.clone(),
        controller::__boomerang::metadata::descriptor(),
        PayloadExports::new("crate::native::__boomerang::payload")?,
        host.clone(),
    )?;
    unavailable.select_instance(&instance, native)?;
    let error = unavailable
        .compile_deployment(&plan, &host, &options)
        .err()
        .expect("wrong target");
    assert_eq!(error.diagnostic.code, DiagnosticCode::TargetMismatch);
    let (mut app, instance, member, plan) = application()?;
    for (id, target) in [
        ("native", &host),
        ("device", &device),
        ("alternate", &device),
    ] {
        app.register_for_target(
            ImplementationId::new(id)?,
            controller::__boomerang::metadata::descriptor(),
            PayloadExports::new(format!("crate::{id}::__boomerang::payload"))?,
            target.clone(),
        )?;
        let result = app.compile_deployment(&plan, &host, &options);
        assert_eq!(result.is_ok(), id == "device");
    }
    app.select_instance(&instance, ImplementationId::new("alternate")?)?;
    let deployment = app.compile_deployment(&plan, &host, &options)?;
    let source = deployment.generate_federate(&member, &TargetContext::new(device.as_str())?)?;
    assert!(source.contains("crate::alternate"));
    assert!(!source.contains("crate::native"));
    Ok(())
}
