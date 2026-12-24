//! Emit scheduler policy and route dependency tables for one enclave.
use super::indices;
use boomerang_builder::compiler::local::{OwnedLocalRoutes, OwnedLocalSchedule};
use boomerang_runtime_types::image::*;
use proc_macro2::TokenStream;
use quote::quote;

/// Render policies over canonical tables without repeating topology.
pub(super) fn render(local: &OwnedLocalSchedule) -> TokenStream {
    let policies = local.reactions.iter().map(policy);
    let range = |r: &tinymap::SliceRange<ReactorIndex>| {
        let start = r.start();
        let len = r.len();
        quote!(SliceRange::new(#start, #len))
    };
    let actions = local.action_dependants.iter().map(range);
    let reactions = local.reaction_dependants.iter().map(range);
    let dependants = local.dependants.iter().copied().map(indices::reactor);
    let c = local.capacities;
    let active = c.active_invocations;
    let (events, admissions, commands, work) = (
        c.events,
        c.admissions,
        c.commands_per_invocation,
        c.work_per_turn,
    );
    let deferred_operations = c.deferred_operations;
    let acknowledgments = c.acknowledgments;
    let route_table = route_table(&local.routes);
    quote! {
        #route_table
        const E0_LOCAL: LocalScheduleImage<'static> = LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&[#(#policies),*]),
            action_dependants: TinyMapRef::from_slice(&[#(#actions),*]),
            reaction_dependants: TinyMapRef::from_slice(&[#(#reactions),*]),
            dependants: &[#(#dependants),*],
            capacities: LocalCapacityImage { active_invocations: #active, events: #events, admissions: #admissions, commands_per_invocation: #commands,
                deferred_operations: #deferred_operations, acknowledgments: #acknowledgments, work_per_turn: #work },
        };
    }
}

/// Emit reaction priority, deadline response and deferred operation limits.
fn policy(policy: &ReactionPolicyImage) -> TokenStream {
    let priority = policy.priority;
    let deferred_operations = policy.deferred_operations;
    let deadline = match policy.deadline {
        None => quote!(None),
        Some(deadline) => {
            let relative = deadline.relative_nanos;
            let miss = match deadline.on_miss {
                DeadlineMissImage::Skip => quote!(DeadlineMissImage::Skip),
                DeadlineMissImage::Fault => quote!(DeadlineMissImage::Fault),
                DeadlineMissImage::ExecuteLate => quote!(DeadlineMissImage::ExecuteLate),
                DeadlineMissImage::Handler(key) => {
                    let key = indices::reaction(key);
                    quote!(DeadlineMissImage::Handler(#key))
                }
            };
            quote!(Some(StartDeadlineImage { relative_nanos: #relative, on_miss: #miss }))
        }
    };
    quote!(ReactionPolicyImage { priority: #priority, deadline: #deadline, deferred_operations: #deferred_operations })
}

/// Emit local route dependency tables when the schedule contains routes.
fn route_table(routes: &OwnedLocalRoutes) -> TokenStream {
    if routes.routes.is_empty() {
        return TokenStream::new();
    }
    let route_rows = routes.routes.values().map(|row| {
        let source = match row.local_source { Some(key) => { let key = indices::route(key); quote!(Some(#key)) }, None => quote!(None) };
        let range = |start, len| quote!(SliceRange::new(#start, #len));
        let upstream = range(row.upstream.start(), row.upstream.len());
        let actions = range(row.actions.start(), row.actions.len());
        let reactions = range(row.reactions.start(), row.reactions.len());
        let reactors = range(row.reactors.start(), row.reactors.len());
        let shutdown = row.shutdown;
        quote!(RouteDependencyImage { local_source: #source, upstream: #upstream, shutdown: #shutdown, actions: #actions, reactions: #reactions, reactors: #reactors })
    });
    let upstream = routes.upstream.iter().copied().map(indices::route);
    let route_actions = routes.actions.iter().copied().map(indices::action);
    let route_reactions = routes.reactions.iter().copied().map(indices::reaction);
    let route_reactors = routes.reactors.iter().copied().map(indices::reactor);
    quote! {
        const E0_LOCAL_ROUTES: LocalRouteScheduleImage<'static> = LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&[#(#route_rows),*]),
            upstream: &[#(#upstream),*], actions: &[#(#route_actions),*], reactions: &[#(#route_reactions),*],
            reactors: &[#(#route_reactors),*],
        };
    }
}
