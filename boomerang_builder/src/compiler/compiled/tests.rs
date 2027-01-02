//! Check binding symbols, sealed image rows and deployment validation.

use super::*;
use crate::compiler::{ComponentInstanceId, ImplementationId, StablePath};
use crate::descriptor::{ReactionSlotId, ReactorSlotId};
use boomerang_runtime_types::image::{IndexSpan, SliceRange, StateSlotIndex};

fn sealed<K: tinymap::Key, V>(values: impl IntoIterator<Item = V>) -> HeapSealedTinyMap<K, V> {
    let mut builder = tinymap::HeapTinyMapBuilder::heap();
    for value in values {
        builder.try_insert(value).unwrap();
    }
    builder.seal()
}

#[test]
fn direct_binding_symbols_reversibly_escape_descriptor_slots() {
    let reactor = ReactorSlotId::new("Match/loop").unwrap();
    let reaction = ReactionSlotId::new("Match/move").unwrap();
    let generated = ReactionSlotId::new("Match/#g1").unwrap();
    let keyword = ReactionSlotId::new("Match/type").unwrap();
    let raw_identifier = ReactionSlotId::from_path(
        StablePath::from_name("Match")
            .unwrap()
            .append_name("r#type")
            .unwrap(),
    );
    let unicode = ReactionSlotId::new("Mätsch/ø").unwrap();
    let separator = ReactorSlotId::new("Match/left/right").unwrap();
    let escaped_separator = ReactorSlotId::new("Match/left_2fright").unwrap();
    let port = RequiredBinding::Port {
        component: ComponentInstanceId::new("root").unwrap(),
        implementation: ImplementationId::new("root-host").unwrap(),
        port: PortSlotId::new("root/input").unwrap(),
    };
    let action = RequiredBinding::Action {
        component: ComponentInstanceId::new("root").unwrap(),
        implementation: ImplementationId::new("root-host").unwrap(),
        action: ActionSlotId::new("root/tick").unwrap(),
    };

    assert_eq!(
        direct_binding_symbol(BindingKind::StateInitializer, reactor.path()),
        "state_Match_2floop"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::Reaction, reaction.path()),
        "reaction_Match_2fmove"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::Reaction, generated.path()),
        "reaction_Match_2f_23g1"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::Reaction, keyword.path()),
        "reaction_Match_2ftype"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::Reaction, raw_identifier.path()),
        "reaction_Match_2fr_2523type"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::Reaction, unicode.path()),
        "reaction_M_c3_a4tsch_2f_c3_b8"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::StateInitializer, separator.path()),
        "state_Match_2fleft_2fright"
    );
    assert_eq!(
        direct_binding_symbol(BindingKind::StateInitializer, escaped_separator.path()),
        "state_Match_2fleft_5f2fright"
    );
    assert_ne!(
        direct_binding_symbol(BindingKind::StateInitializer, reactor.path()),
        direct_binding_symbol(BindingKind::Reaction, reactor.path())
    );
    assert_eq!(port.kind(), BindingKind::Port);
    assert_eq!(port.symbol(), "port_root_2finput");
    assert_eq!(action.kind(), BindingKind::Action);
    assert_eq!(action.symbol(), "action_root_2ftick");
}

#[test]
fn reused_implementation_slots_keep_logical_instances_distinct() {
    let reactor = ReactorSlotId::new("Match").unwrap();
    let left = RequiredBinding::State {
        component: ComponentInstanceId::new("fleet/left").unwrap(),
        implementation: ImplementationId::new("shared-match").unwrap(),
        reactor,
        initializer: None,
    };
    let right = RequiredBinding::State {
        component: ComponentInstanceId::new("fleet/right").unwrap(),
        implementation: ImplementationId::new("shared-match").unwrap(),
        reactor: ReactorSlotId::new("Match").unwrap(),
        initializer: None,
    };

    assert_ne!(left, right);
    assert_eq!(left.symbol(), "state_Match");
    assert_eq!(left.symbol(), right.symbol());
}

fn empty_enclave() -> OwnedEnclaveImage {
    OwnedEnclaveImage {
        declarations: Default::default(),
        callback_arguments: Vec::new(),
        method_positions: Vec::new(),
        layouts: Vec::new(),
        id: StableEnclaveId::new("vehicle/main").unwrap(),
        reactors: sealed([ReactorImage::new(
            BindingSlotIndex::new(0),
            StateSlotIndex::new(0),
            ScopeIndex::new(0),
            IndexSpan::new(0, 0),
            None,
            None,
        )]),
        actions: sealed([]),
        ports: sealed([]),
        reactions: sealed([]),
        modes: sealed([]),
        scopes: sealed([ScopeImage::new(
            None,
            ReactorIndex::new(0),
            None,
            SliceRange::new(0, 1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        )]),
        reaction_triggers: Box::default(),
        reaction_use_ports: Box::default(),
        reaction_effect_ports: Box::default(),
        reaction_actions: Box::default(),
        reaction_modes: Box::default(),
        scope_descendants: Box::new([ScopeIndex::new(0)]),
        scope_logical_actions: Box::default(),
        scope_timer_startups: Box::default(),
        scope_reset_reactions: Box::default(),
        scope_startup_reactions: Box::default(),
        scope_shutdown_reactions: Box::default(),
        startup_actions: Box::default(),
        timer_startup_actions: Box::default(),
        shutdown_reactions: Box::default(),
        shutdown_actions: Box::default(),
        routes: sealed([]),
        binding_images: sealed([OwnedBindingImage::new(
            "state/vehicle/main",
            BindingKind::StateInitializer,
        )]),
        required_bindings: RequiredBindings {
            entries: Box::new([RequiredBinding::State {
                component: ComponentInstanceId::new("vehicle/main").unwrap(),
                implementation: ImplementationId::new("main-host").unwrap(),
                reactor: ReactorSlotId::new("Main").unwrap(),
                initializer: None,
            }]),
        },
        storage_bounds: StorageBounds::new(1, 0, 0, 0, 0, 0),
    }
}

#[test]
fn owned_binding_images_retain_typed_stable_paths() {
    let enclave = empty_enclave();
    let binding = &enclave.binding_images.as_ref()[BindingSlotIndex::new(0)];

    assert_eq!(binding.id.path().to_string(), "state/vehicle/main");
}

#[test]
fn rendered_route_and_binding_rows_are_sealed_before_projection() {
    fn assert_heap_sealed<K: tinymap::Key, V>(_: &HeapSealedTinyMap<K, V>) {}

    let enclave = empty_enclave();
    let route_identities = enclave.route_identity_text();
    let routes = enclave.route_images(&route_identities);
    assert_heap_sealed(&routes);

    let binding_identities = enclave.binding_identity_text();
    let bindings = enclave.binding_rows(&binding_identities);
    assert_heap_sealed(&bindings);
}

#[test]
fn owned_deployment_validates_the_complete_borrowed_hierarchy() {
    fn assert_dense_ref<K: tinymap::Key, V>(_: TinyMapRef<'_, K, V>) {}

    let deployment = OwnedCompiledDeployment::new(
        GlobalFederationImage {
            members: vec![FederateId::new("host").unwrap()].into_boxed_slice(),
            edges: Box::default(),
            boundary_contracts: Box::default(),
        },
        sealed([OwnedFederateImage {
            id: FederateId::new("host").unwrap(),
            target: TargetTriple::new("x86_64-unknown-linux-gnu").unwrap(),
            runtime: RuntimeBackendId::new("native").unwrap(),
            enclaves: IndexSpan::new(0, 1),
        }]),
        sealed([empty_enclave()]),
        OwnedCoordinationProjection::Local,
    )
    .unwrap();

    deployment.with_image(|image| {
        assert_eq!(image.federates.len(), 1);
        assert_eq!(image.enclaves.len(), 1);
        assert_eq!(image.federation.members, &[FederateIndex::new(0)]);
        assert_eq!(image.federates[FederateIndex::new(0)].id().as_str(), "host");
    });
    assert_dense_ref(deployment.federates());
    assert_dense_ref(deployment.enclaves());
    let federates = deployment.federates();
    assert_eq!(
        federates.keys().collect::<Vec<_>>(),
        vec![FederateIndex::new(0)]
    );
    let enclave = &deployment.enclaves()[EnclaveIndex::new(0)];
    assert_dense_ref(enclave.reactors());
    assert_dense_ref(enclave.actions());
    assert_dense_ref(enclave.ports());
    assert_dense_ref(enclave.reactions());
    assert_dense_ref(enclave.modes());
    assert_dense_ref(enclave.scopes());
    assert_dense_ref(enclave.routes());
    assert_dense_ref(enclave.binding_images());
    let reactor = enclave.reactors().get(ReactorIndex::new(0)).unwrap();
    assert_eq!(reactor.state_binding(), BindingSlotIndex::new(0));
    enclave
        .with_view(|view| {
            assert_eq!(view.enclave_id().as_str(), "vehicle/main");
            assert_eq!(
                view.reactors()[ReactorIndex::new(0)].state_binding(),
                BindingSlotIndex::new(0)
            );
            assert_eq!(
                view.required_binding_id(BindingSlotIndex::new(0)).as_str(),
                "state/vehicle/main"
            );
        })
        .unwrap();

    let invalid = OwnedCompiledDeployment::new(
        GlobalFederationImage {
            members: Box::default(),
            edges: Box::default(),
            boundary_contracts: Box::default(),
        },
        deployment.federates,
        deployment.enclaves,
        deployment.coordination,
    );
    assert!(invalid.is_err());
}
