//! Generate a closed application and its run-to-completion helper.
use super::{companion, indices, storage};
use anyhow::{ensure, Context, Result};
use boomerang_builder::compiler::*;
use boomerang_runtime_types::image::{BindingKind, DeadlineMiss};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

/// Select the target state constructor independently of metadata.
#[derive(Default)]
pub enum RunnerConstructor {
    #[default]
    Initialize,
    Default,
    /// A fallible Rust function or closure that receives the instance configuration.
    Factory(String),
}

/// One target type and constructor expression paired with the host declaration.
pub struct RunnerTarget {
    pub state: String,
    pub constructor: RunnerConstructor,
    pub config: String,
}

/// Generate a runner for a closed application. The enclosing module imports the facade as api.
pub fn local_runner(
    program: &LocalProgram,
    targets: BTreeMap<String, RunnerTarget>,
) -> Result<String> {
    render_schedule(program, targets, None, Schedule::Explicit)
}

/// Select a target payload set by its Rust type in the generated module.
pub fn local_runner_with_payloads(
    program: &LocalProgram,
    targets: BTreeMap<String, RunnerTarget>,
    payload_type: &str,
) -> Result<String> {
    render_schedule(
        program,
        targets,
        Some(syn::parse_str(payload_type)?),
        Schedule::Explicit,
    )
}

/// Shared declarations provide typed callbacks. Explicit targets can implement only invoke.
pub(in crate::render) fn authored_schedule(
    program: &LocalProgram,
    targets: BTreeMap<String, RunnerTarget>,
) -> Result<String> {
    render_schedule(program, targets, None, Schedule::Authored)
}

/// Source of callback bindings for the generated schedule.
enum Schedule {
    /// Use the invocation interface of explicit target types.
    Explicit,
    /// Use typed callbacks from shared declarations.
    Authored,
    /// Generate callbacks for the selected deployment components.
    Deployment,
}

/// Combine the compiled tables, storage and target callbacks into a generated runner.
fn render_schedule(
    program: &LocalProgram,
    targets: BTreeMap<String, RunnerTarget>,
    payload_type: Option<syn::Type>,
    schedule: Schedule,
) -> Result<String> {
    let (image, local) = program.parts();
    let payload_slots = program.payload_slots();
    let namespace = indices::KeySpace::local();
    let (keys, tables) = image.with_image(|view| {
        (
            namespace.enclave_keys(&view, None, quote!()),
            super::super::image::render_enclave_image(0, &view, &namespace),
        )
    });
    let storage = storage::render(image, local);
    let policies = companion::render(local);
    let Projection {
        states,
        configs,
        defaults,
        schemas,
        methods,
        invoke,
        child_slots,
        verify,
        initialize,
        registry,
        layout,
        max_args,
    } = project(image, targets, payload_type, schedule)?;
    let commands = local.capacities.commands_per_invocation as usize;
    let admissions = local.capacities.admissions as usize;
    let reactors = image.reactors().len();
    let payloads = payload_slots as usize;
    let delays = program.delays().iter().map(|(out, input, ns)| {
        let out = out.as_u32();
        let input = input.as_u32();
        quote!((PortIndex::new(#out),PortIndex::new(#input),#ns))
    });
    super::super::format_rust(quote! {
        use super::api::__generated::{image::*,IndexSpan,SliceRange,TinyMapRef,runtime};
        use super::api::{self,portable};
        #keys #storage #tables #policies
        #(#schemas)*
        pub(super) struct States{#(#states),*}
        pub struct Config{#(#configs),*}
        pub fn config()->Config{Config{#(#defaults),*}}
        impl portable::Target for States{
            fn method(id:ReactionIndex)->Option<&'static portable::Method>{
                match id {#(#methods,)*_=>None}
            }
            fn invoke(&mut self,id:ReactionIndex,frame:&api::Frame<'_>)->api::InvocationResult{
                match id {#(#invoke,)*_=>Err("unknown callback")}
            }
        }
        /// Admission storage for one run. The runner lends it to the application after schedule validation.
        type Gate = runtime::sched::admission::DeterministicGate<'static,#admissions,#reactors>;

        /// Construct a closed application. The runtime validates its gate before any state initializer runs.
        fn application<'a,C:runtime::execution::timing::Clock>(tables:(&'a mut Storage,&'a mut Option<Gate>),
            config:Config,timeout:Option<core::time::Duration>,clock:C,native:bool,observer:runtime::telemetry::Observer,diagnostics:runtime::diagnostics::Diagnostics
        )->Result<runtime::execution::application::ApplicationInstance<
            'static,&'a mut Storage,C,runtime::execution::failure::DeterministicSignal,
            &'a mut Gate,
            portable::Dispatch<States,#max_args,#commands,#payloads,impl api::PayloadSet>
        >,api::Error>{
            use runtime::{execution::{application::ApplicationResources,driver::Driver,failure::DeterministicSignal,setup::*},time::ExecutionEpoch};
            let (storage,gate)=tables;
            let layout=#layout;
            #(#child_slots)*
            #(#verify)*
            let epoch=ExecutionEpoch(1);
            let profile=ExecutionProfile{epoch,pacing:if native{Pacing::Native}else{Pacing::Logical},physical_mapping:native,allow_execute_late:false};
            let enclave=EnclaveImageView::new(E0_IMAGE).map_err(|_|"invalid enclave")?;
            static DELAYS:&[(PortIndex,PortIndex,u64)] = &[#(#delays),*];
            let view=LocalScheduleView::new(enclave,E0_LOCAL).map_err(|_|"invalid local schedule")?.with_delays(DELAYS).ok_or("invalid local delays")?;
            let gate=gate.insert(Gate::new(view.reborrow(),epoch).map_err(|_|"invalid admission")?);
            let registry=portable::Registry(&[#(#registry),*]);
            let prepared=Prepared::new(view,profile,&registry,false).map_err(|_|"invalid bindings")?;

            let mut resources=match ApplicationResources::new(prepared,storage,gate){
                Ok(resources)=>resources.with_diagnostics(diagnostics),
                Err(_)=>return Err("machine setup"),
            };
            resources.stop_when_idle(timeout).map_err(|_|"application timeout")?;
            resources.observe(observer);
            resources.try_initialize(Driver::new(clock),DeterministicSignal::default(),|context|{
                let states=States{#(#initialize),*};
                layout.dispatch::<_,#max_args,#commands,#payloads>(context.epoch(),states)
            }, |_|"invalid admission")
        }

        /// Run the closed application until termination.
        pub fn run(config:Config)->Result<runtime::sched::machine::Terminal,api::Error>{
            run_with_timeout(config,None).map(|(end,_)|end)
        }
        /// Run a closed application with a caller-selected scheduler sink.
        #[allow(dead_code)]
        pub fn run_with_diagnostics(config:Config, diagnostics:runtime::diagnostics::Diagnostics)->Result<runtime::sched::machine::Terminal,api::Error>{
            run_observed(config,diagnostics).map(|(end,_)|end)
        }
        pub(super) fn run_observed(config:Config,diagnostics:runtime::diagnostics::Diagnostics)->Result<(runtime::sched::machine::Terminal,States),api::Error>{
            drive(config,None,runtime::execution::driver::NoClock,false,Default::default(),diagnostics,|_,_|Err("unexpected wait"))
        }
        pub(super) fn run_with_timeout(config:Config,timeout:Option<core::time::Duration>)->Result<(runtime::sched::machine::Terminal,States),api::Error>{
            run_with_clock(config,timeout,runtime::execution::driver::NoClock,false,Default::default(),|_,_|Err("unexpected wait"))
        }
        pub(super) fn run_with_clock<C:runtime::execution::timing::Clock>(config:Config,timeout:Option<core::time::Duration>,clock:C,native:bool,observer:runtime::telemetry::Observer,wait:impl FnMut(&C,runtime::time::ClockSample)->Result<(),api::Error>)->Result<(runtime::sched::machine::Terminal,States),api::Error> {
            drive(config,timeout,clock,native,observer,Default::default(),wait)
        }
        fn drive<C:runtime::execution::timing::Clock>(config:Config,timeout:Option<core::time::Duration>,clock:C,native:bool,observer:runtime::telemetry::Observer,diagnostics:runtime::diagnostics::Diagnostics,mut wait:impl FnMut(&C,runtime::time::ClockSample)->Result<(),api::Error>)->Result<(runtime::sched::machine::Terminal,States),api::Error> {
            use runtime::execution::{application::Application as _, driver::DriverStep, failure::WaitRegistration};
            // Keep both tables in the caller's frame to avoid copies of large fixed arrays.
            let mut storage=new_storage().map_err(|_|"invalid storage")?;
            let mut gate=None;
            let mut app=application((&mut storage,&mut gate),config,timeout,clock,native,observer,diagnostics)?;
            loop {
                match app.step().map_err(|error|match error{
                    runtime::error::ExecutionError::Invocation => app.bindings().callback_error().unwrap_or("execution failed"),
                    runtime::error::ExecutionError::Capacity{resource:"events"}=>"event queue capacity exceeded",
                    runtime::error::ExecutionError::Capacity{..}=>"execution capacity exceeded",
                    _=>"execution failed"
                })?{
                    DriverStep::Terminal(end)=>return Ok((end,app.into_bindings().into_states())),
                    DriverStep::Continue=>(),
                    DriverStep::Pending{registration:WaitRegistration::Ready,..}=>continue,
                    DriverStep::Pending{wait:w,..}=>wait(app.clock(),w.physical_release.ok_or("unexpected wait in closed application")?)?
                }
            }
        }
    })
}

/// Both closed and routed schedules verify the same target declarations.
struct Projection {
    /// Typed state fields for the selected reactors.
    states: Vec<TokenStream>,
    /// Configuration fields that the caller supplies.
    configs: Vec<TokenStream>,
    /// Default configuration expressions for generated fields.
    defaults: Vec<TokenStream>,
    /// Static descriptions of child interfaces, fields and methods.
    schemas: Vec<TokenStream>,
    /// Match arms that map reaction indices to method metadata.
    methods: Vec<TokenStream>,
    /// Dispatch arms for target reaction callbacks.
    invoke: Vec<TokenStream>,
    /// Temporary slots for configuration from parent reactors.
    child_slots: Vec<TokenStream>,
    /// Checks for schema compatibility and declared state bounds.
    verify: Vec<TokenStream>,
    /// Field expressions that construct reactor state.
    initialize: Vec<TokenStream>,
    /// Binding kinds in compiled slot order.
    registry: Vec<TokenStream>,
    /// Expression that selects storage for the target payload types.
    layout: TokenStream,
    /// Largest argument list that callback dispatch must support.
    max_args: usize,
}

/// Map compiled declarations to target state types, schemas and dispatch code.
fn project(
    image: &OwnedEnclaveImage,
    mut targets: BTreeMap<String, RunnerTarget>,
    payload_type: Option<syn::Type>,
    schedule: Schedule,
) -> Result<Projection> {
    let deployment = matches!(schedule, Schedule::Deployment);
    let mut states = Vec::new();
    let mut identifiers = std::collections::BTreeSet::new();
    let types = targets
        .iter()
        .map(|(name, target)| Ok((name.clone(), syn::parse_str::<syn::Type>(&target.state)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let layout = if let Some(ty) = payload_type {
        quote!(portable::storage::Layout::<#ty>::selected())
    } else {
        let interfaces = types.values();
        quote!(portable::storage::Layout::<portable::storage::Empty>::selected()#(.include::<#interfaces,_,_>())*)
    };
    let mut configs = Vec::new();
    let mut child_slots = Vec::new();
    let indices = image
        .reactor_declarations()
        .enumerate()
        .map(|(i, (id, _, _))| (id.to_string(), format_ident!("child_config_{i}")))
        .collect::<BTreeMap<_, _>>();
    let mut defaults = Vec::new();
    let mut verify = Vec::new();
    let mut initialize = Vec::new();
    let mut schemas = Vec::new();
    let mut methods = Vec::new();
    let mut invoke = Vec::new();
    let mut exports = BTreeMap::new();
    let mut positions = BTreeMap::new();
    for (key, _) in image.reactions().iter() {
        if let Some(callback) = image.authored_callback(key) {
            positions.insert(
                (callback.component, callback.position),
                (key, callback.arguments),
            );
        }
    }
    let mut max_args = 0usize;
    for (index, (instance, decl, bounds)) in image.reactor_declarations().enumerate() {
        let name = instance.to_string();
        let target = targets
            .remove(&name)
            .with_context(|| format!("missing target {name}"))?;
        let root = StablePath::from_name(decl.implementation.as_str())?;
        let mut export = |path: &StablePath, kind: BindingKind| {
            let key = (name.clone(), direct_binding_symbol(kind, path));
            exports.insert(key, kind);
        };
        export(&root, BindingKind::StateInitializer);
        // Deployment checks use private configuration slots. An instance name
        // such as compute-1 need not be a Rust identifier.
        let field_name = if deployment {
            format!("slot_{index}")
        } else {
            format!(
                "instance_{}",
                name.split(['/', '.'])
                    .map(|part| part.trim_start_matches('_').trim_start_matches('#'))
                    .collect::<Vec<_>>()
                    .join("_")
            )
        };
        ensure!(
            identifiers.insert(field_name.clone()),
            "conflicting generated state for {name}"
        );
        let state = syn::parse_str::<syn::Ident>(&field_name)
            .context("invalid reactor instance identifier")?;
        let schema = format_ident!("SCHEMA_{index}");
        let ty = syn::parse_str::<syn::Type>(&target.state)?;
        states.push(quote!(pub(super) #state:#ty));
        let config_ty = quote!(<<#ty as api::Describe>::Declaration as api::Reactor>::Config);
        // The associated configuration type can be unit or a move-only value.
        let config = format_ident!("configured_{index}");
        if instance.path().parent().is_some() {
            ensure!(
                target.config.is_empty(),
                "child {name} receives configuration from its parent"
            );
            let slot = &indices[&name];
            child_slots.push(quote!(let mut #slot:Option<#config_ty>=None;));
            verify.push(
                quote!(#[allow(clippy::let_unit_value)] let #config:#config_ty=#slot.take().ok_or("missing child configuration")?;),
            );
        } else {
            let expr = syn::parse_str::<syn::Expr>(&target.config)?;
            configs.push(quote!(pub #state:#config_ty));
            defaults.push(quote!(#state:#expr));
            verify.push(
                quote!(#[allow(clippy::let_unit_value)] let #config:#config_ty=config.#state;),
            );
        }
        let mut capture = Vec::new();
        if let boomerang_builder::DescriptorBound::Known(bytes) = bounds.state_bytes {
            verify.push(quote!(if core::mem::size_of::<#ty>() as u64 > #bytes{return Err("state exceeds declared bound")}));
        }

        let initializer = match target.constructor {
            RunnerConstructor::Initialize => {
                quote!(<#ty as api::Initialize>::initialize(#config)?)
            }
            RunnerConstructor::Default => quote!(<#ty as Default>::default()),
            RunnerConstructor::Factory(expr) => {
                let factory = syn::parse_str::<syn::Expr>(&expr)?;
                quote!((#factory)(#config)?)
            }
        };
        initialize.push(quote!(#state:#initializer));
        let mut children = Vec::new();
        let mut fields = Vec::new();

        for field in &decl.fields {
            let key = match field.schema() {
                Some(schema) => {
                    let key = schema.key;
                    quote!(Some(#key))
                }
                None => quote!(None),
            };
            let child_mode = match field {
                ReactorField::ChildInput(path, _) | ReactorField::ChildOutput(path, _) => decl
                    .fields
                    .iter()
                    .find_map(|f| match f {
                        ReactorField::ScopedChild(child, mode)
                            if path
                                .strip_prefix(child.as_str())
                                .is_some_and(|suffix| suffix.starts_with('.')) =>
                        {
                            Some(quote!(Some(#mode)))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| quote!(None)),
                _ => quote!(None),
            };
            let (path, kind, binding) = match field {
                ReactorField::Child(n) | ReactorField::ScopedChild(n, _) => {
                    let child = decl.field_path(instance.path(), n)?.to_string();
                    let selected = types.get(&child).context("missing child export")?;
                    let slot = indices
                        .get(&child)
                        .context("missing child configuration slot")?;
                    capture.push(quote!(#n=>{
                        type ChildConfig=<<#selected as api::Describe>::Declaration as api::Reactor>::Config;
                        let Some(cell)=value.downcast_ref::<core::cell::Cell<Option<ChildConfig>>>() else{return false};
                        let Some(config)=cell.take() else{return false};
                        #slot.replace(config).is_none()
                    }));
                    let scope = match field {
                        ReactorField::ScopedChild(_, mode) => quote!(Some(#mode)),
                        _ => quote!(None),
                    };
                    children.push(quote!((#n,core::any::TypeId::of::<#selected>,#scope)));
                    continue;
                }
                ReactorField::ChildInput(n, _) => {
                    fields.push(quote!((#n,api::Kind::Input,#key,#child_mode)));
                    continue;
                }
                ReactorField::ChildOutput(n, _) => {
                    fields.push(quote!((#n,api::Kind::Output,#key,#child_mode)));
                    continue;
                }
                ReactorField::Deadline(n, ns) => {
                    fields.push(quote!((#n,api::Kind::Deadline(#ns),None,None)));
                    continue;
                }
                ReactorField::Modes(n, initial) => {
                    fields.push(quote!((#n,api::Kind::Modes(#initial),None,None)));
                    continue;
                }
                ReactorField::Input(n, _) => (n, quote!(api::Kind::Input), BindingKind::Port),
                ReactorField::Output(n, _) => (n, quote!(api::Kind::Output), BindingKind::Port),
                ReactorField::ScopedTimer(n, ns, None, _) => {
                    (n, quote!(api::Kind::Once(#ns)), BindingKind::Action)
                }
                ReactorField::ScopedTimer(n, offset, Some(period), _)
                | ReactorField::Periodic(n, offset, period) => (
                    n,
                    quote!(api::Kind::Timer{offset:#offset,period:#period}),
                    BindingKind::Action,
                ),
                ReactorField::Physical(n, ns, _, _) if deployment => {
                    (n, quote!(api::Kind::Physical(#ns)), BindingKind::Action)
                }
                ReactorField::Physical(..) => {
                    anyhow::bail!("physical actions require native ingress")
                }
                ReactorField::Logical(n, ns, _, _) => {
                    (n, quote!(api::Kind::Logical(#ns)), BindingKind::Action)
                }
                ReactorField::Timer(n, ns) => {
                    (n, quote!(api::Kind::Once(#ns)), BindingKind::Action)
                }
            };
            export(&decl.field_path(&root, path)?, binding);
            let mode = match field {
                ReactorField::ScopedTimer(_, _, _, name)
                | ReactorField::Physical(_, _, Some(name), _)
                | ReactorField::Logical(_, _, Some(name), _) => quote!(Some(#name)),
                _ => quote!(None),
            };
            fields.push(quote!((#path,#kind,#key,#mode)));
        }
        let take_child = if capture.is_empty() {
            quote!(|_, _| false)
        } else {
            quote!(|name,value|match name{#(#capture,)* _=>false})
        };
        // Explicit targets can declare their methods in a different order.
        // Only these targets need a schema-to-implementation table after verification.
        let bound = format_ident!("methods_{index}");
        if matches!(schedule, Schedule::Explicit) {
            let count = decl.reactions.len();
            states.push(quote!(#bound: [api::MethodIndex; #count]));
            initialize.push(quote!(#bound));
            verify.push(quote! {
                let mut #bound = [api::MethodIndex::default(); #count];
                layout.verify::<#ty>(&#schema, &#config, #take_child, |i, method| #bound[i] = method)?;
            });
        } else {
            verify.push(quote!(layout.verify::<#ty>(&#schema, &#config, #take_child, |_, _| {})?;));
        }
        let mut rows = Vec::new();
        for (i, m) in decl.reactions.iter().enumerate() {
            let id = &m.name;
            export(&root.append_name(id.as_str())?, BindingKind::Reaction);
            let (reaction, ports) = positions
                .remove(&(instance, i))
                .context("unresolved callback")?;
            let mut parameters = Vec::new();
            let bindings = m.bind_arguments(ports)?;
            let mut member_count = 0;
            max_args = max_args.max(bindings.len());
            for binding in bindings {
                let required = matches!(
                    binding,
                    ArgumentBinding::Read(_, _, true) | ArgumentBinding::ActionRead(_, _, true)
                );
                let mut timer = quote!(None);
                let (role, path, port) = match binding {
                    ArgumentBinding::ActionRead(path, p, _) => {
                        let i = p.as_u32();
                        timer = quote!(Some(ActionIndex::new(#i)));
                        (quote!(Read), path, quote!(None))
                    }
                    ArgumentBinding::Schedule(path, p) | ArgumentBinding::Presence(path, p) => {
                        let i = p.as_u32();
                        timer = quote!(Some(ActionIndex::new(#i)));
                        let role = if matches!(binding, ArgumentBinding::Schedule(..)) {
                            quote!(Schedule)
                        } else {
                            quote!(Presence)
                        };
                        (role, path, quote!(None))
                    }
                    ArgumentBinding::Read(path, p, _) | ArgumentBinding::Write(path, p) => {
                        let i = p.as_u32();
                        let role = if matches!(binding, ArgumentBinding::Read(..)) {
                            quote!(Read)
                        } else {
                            quote!(Write)
                        };
                        (role, path, quote!(Some(PortIndex::new(#i))))
                    }
                    ArgumentBinding::Transition(path, kind) => {
                        let role = match kind {
                            ModeTransitionKind::Reset => quote!(Reset),
                            ModeTransitionKind::History => quote!(History),
                        };
                        (role, path, quote!(None))
                    }
                    ArgumentBinding::Bank {
                        path,
                        write,
                        members,
                    } => {
                        member_count += members.len();
                        let role = if write { quote!(Write) } else { quote!(Read) };
                        let members = members.into_iter().map(|(name, port)| {
                            let port = indices::port(port);
                            quote!((#name, #port))
                        });
                        parameters.push(quote!(portable::Parameter{role:api::Role::#role,path:#path,port:None,timer:None,required:false,members:&[#(#members),*]}));
                        continue;
                    }
                    ArgumentBinding::Tag => (quote!(Tag), "", quote!(None)),
                    ArgumentBinding::Stop => (quote!(Stop), "", quote!(None)),
                };
                parameters.push(quote!(portable::Parameter{role:api::Role::#role,path:#path,port:#port,timer:#timer,required:#required,members:&[]}));
            }

            max_args = max_args.max(member_count);
            let triggers = m.triggers.iter().map(|t| match t {
                ReactionTrigger::Reset => "reset",
                ReactionTrigger::Startup => "startup",
                ReactionTrigger::Shutdown => "shutdown",
                ReactionTrigger::Field(n) => n,
            });
            let mode = m.mode.as_deref().unwrap_or_default();
            let priority = m.priority;
            let mutable = m.mutable;
            let effect = crate::render::image::effect_contract(m.external_effect);
            let deadline = match &m.deadline {
                Some((ns, response)) => {
                    let variant = match response {
                        DeadlineMiss::Handler(id) => quote!(Handler(#id)),
                        DeadlineMiss::Skip => quote!(Skip),
                        DeadlineMiss::ExecuteLate => quote!(ExecuteLate),
                        DeadlineMiss::Fault => quote!(Fault),
                    };
                    quote!(Some((#ns,api::DeadlineMiss::#variant)))
                }
                None => quote!(None),
            };
            rows.push(quote!(portable::Method{effect:#effect,deadline:#deadline,mode:#mode,name:#id,priority:#priority,mutable:#mutable,triggers:&[#(#triggers),*],parameters:&[#(#parameters),*]}));
            let reaction = indices::reaction(reaction);
            let position = format_ident!("{schema}_METHOD_{i}");
            match schedule {
                Schedule::Explicit => invoke.push(quote!(
                    #reaction => api::ReactorImplementation::invoke(&mut self.#state, self.#bound[#position], frame)
                )),
                Schedule::Authored => {
                    let adapter = super::reaction_adapter(id);
                    invoke.push(quote!(
                        #reaction => self.#state.#adapter(frame)
                    ));
                }
                // Routed schedules use the callback bridge and only need the schema.
                Schedule::Deployment => continue,
            }
            schemas.push(quote!(const #position: usize = #i;));
            methods.push(quote!(#reaction=>Some(&#schema.methods[#position])));
        }
        schemas.push(quote!(static #schema:portable::Schema=portable::Schema{children:&[#(#children),*],fields:&[#(#fields),*],methods:&[#(#rows),*]};));
    }
    ensure!(targets.is_empty(), "unused runner targets");
    ensure!(positions.is_empty(), "missing reaction export");
    let mut registry = Vec::new();
    for binding in image.required_bindings().iter() {
        if deployment && !types.contains_key(&binding.component().to_string()) {
            continue;
        }
        let key = (binding.component().to_string(), binding.symbol());
        let kind = exports.remove(&key).context("missing target export")?;
        registry.push(match kind {
            BindingKind::StateInitializer => quote!(BindingKind::StateInitializer),
            BindingKind::Reaction => quote!(BindingKind::Reaction),
            BindingKind::Port => quote!(BindingKind::Port),
            BindingKind::Action => quote!(BindingKind::Action),
        });
    }
    Ok(Projection {
        states,
        configs,
        defaults,
        schemas,
        methods,
        invoke,
        child_slots,
        verify,
        initialize,
        registry,
        layout,
        max_args,
    })
}

/// Verify the member-local state types and method contracts before initialization.
pub(super) fn routed_checks(
    image: &OwnedEnclaveImage,
    exports: &BTreeMap<ImplementationId, crate::PayloadExports>,
) -> Result<TokenStream> {
    use quote::ToTokens;
    let mut targets = BTreeMap::new();
    let mut facade = None;
    for (instance, decl, _) in image.reactor_declarations() {
        let export = &exports[&ImplementationId::new(decl.implementation.as_str())?];
        let config = export
            .authored
            .as_ref()
            .and_then(|target| {
                facade = Some(&target.facade);
                target.configs.get(instance)
            })
            .with_context(|| format!("missing typed target for {instance}"))?;
        targets.insert(
            instance.to_string(),
            RunnerTarget {
                state: export.path.to_token_stream().to_string(),
                config: config.clone(),
                constructor: RunnerConstructor::Initialize,
            },
        );
    }
    let Some(facade) = facade else {
        return Ok(quote!(
            struct PreparedConfigs;
            fn prepare_configs() -> Result<PreparedConfigs, runtime::error::ExecutionError> {
                Ok(PreparedConfigs)
            }
        ));
    };
    let Projection {
        configs,
        defaults,
        schemas,
        layout,
        verify,
        child_slots,
        ..
    } = project(image, targets, None, Schedule::Deployment)?;
    // Metadata and target can come from separate compilations. Even equal payload
    // types must not allow two sender parameters to swap their destinations.
    let mut sender_checks = Vec::new();
    for binding in image.required_bindings().iter() {
        let RequiredBinding::State {
            implementation,
            initializer: Some(required),
            ..
        } = binding
        else {
            continue;
        };
        if required.actions.is_empty() {
            continue;
        }
        let ty = &exports[implementation].path;
        let mut expected = Vec::new();
        for action in &required.actions {
            let Some(StablePathSegment::Name(path)) = action.slot.path().segments().last() else {
                anyhow::bail!("invalid physical sender path {}", action.slot);
            };
            let slot = image.actions()[action.index]
                .binding()
                .context("missing physical sender payload")?;
            let payload = super::bindings::local_path(image, exports, slot);
            let path = path.as_ref();
            expected.push(quote!((#path, core::any::TypeId::of::<#payload>())));
        }
        sender_checks.push(quote! {
            if <#ty as api::Describe>::SENDERS != [#(#expected),*] {
                return Err("physical sender signature differs from the compiled declaration");
            }
        });
    }
    let mut fields = Vec::new();
    let mut names = Vec::new();
    for (index, (_, decl, _)) in image.reactor_declarations().enumerate() {
        let ty = &exports[&ImplementationId::new(decl.implementation.as_str())?].path;
        let field = format_ident!("configured_{index}");
        fields.push(
            quote!(#field: <<#ty as #facade::Describe>::Declaration as #facade::Reactor>::Config),
        );
        names.push(field);
    }
    Ok(quote! {
        struct PreparedConfigs { #(#fields,)* }
        fn prepare_configs() -> Result<PreparedConfigs, runtime::error::ExecutionError> {
            use #facade::{self as api, portable};
            fn verify_targets() -> Result<PreparedConfigs, api::Error> {
                #(#sender_checks)*
                #(#schemas)*
                struct Config { #(#configs),* }
                let config = Config { #(#defaults),* };
                let layout = #layout;
                #(#child_slots)*
                #(#verify)*
                Ok(PreparedConfigs { #(#names,)* })
            }
            verify_targets().map_err(|_| runtime::error::ExecutionError::Invocation)
        }
    })
}
