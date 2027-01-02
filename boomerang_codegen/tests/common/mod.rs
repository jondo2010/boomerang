use boomerang_builder::compiler::*;
use boomerang_codegen::*;

pub mod explicit;
pub mod controller {
    use super::explicit::*;
    pub fn definition() -> Definition {
        Definition {
            root: "Controller",
            contract: "example.controller",
            bounds: [16, 1024, 512, 256],
            ports: &[],
            actions: vec![],
            modes: &[],
            bodies: vec![body("tick", "startup")],
        }
    }
    // The registration helper accepts a module with this public metadata entry point.
    pub mod __boomerang {
        pub mod metadata {
            pub fn descriptor() -> boomerang_builder::ComponentDescriptor {
                super::super::definition().descriptor()
            }
        }
    }
}
pub fn topology() -> ApplicationTopology {
    let mut topology = ApplicationTopologyBuilder::new("app").unwrap();
    let enclave = "first";
    controller::definition()
        .install(&mut topology, "first", Some(enclave))
        .unwrap();
    controller::definition()
        .install(&mut topology, "second", Some(enclave))
        .unwrap();
    topology.finish().unwrap()
}
pub fn configuration() -> DeploymentConfiguration {
    DeploymentConfiguration {
        name: "test".into(),
        placements: vec![PlacementAssignment::new(
            PlacementGroupId::new("placement/first").unwrap(),
            FederateId::new("local").unwrap(),
        )],
        federates: vec![FederateConfig::new(
            FederateId::new("local").unwrap(),
            TargetTriple::new("x86_64-unknown-linux-gnu").unwrap(),
            RuntimeBackendId::new("reference").unwrap(),
            boomerang_runtime_types::image::RecoveryPolicy::FailStop,
        )],
        coordination: CoordinationSelection::Local,
        boundaries: vec![],
    }
}
pub fn target() -> TargetContext {
    TargetContext::new("x86_64-unknown-linux-gnu").unwrap()
}
pub fn compilation() -> Compilation {
    Compilation::new(
        topology(),
        configuration(),
        FederateId::new("local").unwrap(),
        target(),
    )
}
pub fn register(compilation: &mut Compilation, name: &str, path: &str) {
    compilation
        .register(
            ImplementationId::new(name).unwrap(),
            controller::__boomerang::metadata::descriptor(),
            PayloadExports::new(path).unwrap(),
        )
        .unwrap();
}
pub fn select(compilation: &mut Compilation, component: &str, implementation: &str) {
    compilation
        .select(
            ComponentInstanceId::new(component).unwrap(),
            ImplementationId::new(implementation).unwrap(),
        )
        .unwrap();
}
pub fn ready() -> Compilation {
    let mut c = compilation();
    register(
        &mut c,
        "controller",
        "crate::controller::__boomerang::payload",
    );
    select(&mut c, "first", "controller");
    select(&mut c, "second", "controller");
    c
}
