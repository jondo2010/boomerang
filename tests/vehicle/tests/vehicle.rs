//! Exercise admission, delayed delivery and failure over the production transport.
#![deny(clippy::missing_docs_in_private_items)]

use deployment_process::Process;

/// Use independently built participants when the caller supplies their directory.
fn participant(name: &str, test_binary: &str) -> String {
    match std::env::var_os("VEHICLE_BIN_DIR") {
        Some(dir) => std::path::PathBuf::from(dir)
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
            .into_os_string()
            .into_string()
            .expect("vehicle binary path must be UTF-8"),
        None => test_binary.to_owned(),
    }
}

/// A changed delay must fail before the first reaction. A failed reaction must stop both peers.
#[test]
fn independent_vehicle_artifacts() {
    let rti = participant("vehicle-rti", env!("CARGO_BIN_EXE_test-vehicle-rti"));
    let controller = participant(
        "vehicle-controller",
        env!("CARGO_BIN_EXE_test-vehicle-controller"),
    );
    let sensor = participant("vehicle-sensor", env!("CARGO_BIN_EXE_test-vehicle-sensor"));
    let incompatible = env!("CARGO_BIN_EXE_test-incompatible-sensor");
    for (scenario, binary) in [
        ("matching", sensor.as_str()),
        ("incompatible", incompatible),
        ("--fail", sensor.as_str()),
    ] {
        let (rti, address) = Process::start_server(&rti, &[]);
        let controller = Process::start(&controller, &[&address]);
        let mut args = vec![address.as_str()];
        if scenario == "--fail" {
            args.push("--fail");
        }
        let sensor = Process::start(binary, &args);
        let sensor = sensor.output();
        let controller = controller.output();
        let rti = rti.output();
        for output in [&sensor, &controller, &rti] {
            assert_eq!(
                output.status.success(),
                scenario == "matching",
                "{scenario}: {sensor:?} {controller:?} {rti:?}"
            );
            assert!(
                !String::from_utf8_lossy(&output.stderr).contains("timed out"),
                "{output:?}"
            );
        }
        let received = String::from_utf8(sensor.stdout).unwrap();
        if scenario == "incompatible" {
            assert!(
                String::from_utf8_lossy(&rti.stderr).contains("Admission(Coordination)"),
                "{rti:?}"
            );
            assert!(received.is_empty());
            continue;
        }
        let mut lines = received.lines();
        assert_eq!(lines.next(), Some("command 42 at 1000000 ns:0"));
        if scenario == "--fail" {
            assert_eq!(sensor.status.code(), Some(42));
        } else {
            let stop = String::from_utf8(controller.stdout).unwrap();
            assert!(stop.starts_with("stopped at "));
            assert_eq!(lines.next(), Some(stop.trim()));
        }
        assert_eq!(lines.next(), None);
    }
}

/// Each role can use build tools on the host. The RTI runs without a scheduler.
#[test]
fn vehicle_target_dependencies_stay_independent() {
    let roles = ["vehicle-controller", "vehicle-sensor", "vehicle-rti"];
    let host_tools = [
        "vehicle-topology",
        "boomerang_builder",
        "boomerang_codegen",
        "cargo-boomerang",
    ];
    let scheduler = ["boomerang", "boomerang_runtime", "boomerang_hosted"];

    for role in roles {
        let output = std::process::Command::new(env!("CARGO"))
            .args(["tree", "-p", role, "--edges=normal,no-proc-macro"])
            .args(["--prefix=none", "--color=never"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{role}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let tree = String::from_utf8(output.stdout).unwrap();
        for line in tree.lines().skip(1) {
            let name = line.split_whitespace().next().unwrap();
            assert!(!roles.contains(&name), "{role} links another role: {name}");
            assert!(!host_tools.contains(&name), "{role} links host tool {name}");
            if role == "vehicle-rti" {
                assert!(!scheduler.contains(&name), "RTI links {name}");
            }
        }
    }
}
