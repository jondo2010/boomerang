//! Typed arrays for adjacent ports that use the same exported value type.
use super::{indices, RenderContext};
use boomerang_runtime_types::image::PortIndex;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// One generated table of current-tag ports with the same value type.
struct PortTable {
    /// Field that owns the table in the generated storage.
    field: syn::Ident,
    /// Concrete type of the values in this table.
    ty: TokenStream,
    /// Port indices assigned to the table.
    ports: Vec<PortIndex>,
}

/// Typed current-tag table layout and its port-to-field mapping.
pub(super) struct PortTables {
    /// Tables in generated storage order.
    tables: Vec<PortTable>,
    /// Field lookup by canonical port index.
    port_fields: tinymap::TinyMap<PortIndex, syn::Ident>,
}

impl PortTables {
    /// Groups consecutive ports by their exported payload types.
    pub fn new(context: &RenderContext<'_>) -> Self {
        let image = context.image;
        let mut tables = Vec::new();
        let mut port_fields = tinymap::TinyMap::with_capacity(image.ports().len());
        let mut previous = None;
        for (port, row) in image.ports().iter() {
            let binding = image
                .required_bindings()
                .get(row.binding())
                .expect("checked port binding");
            let signature = (binding.implementation(), binding.symbol());
            if previous.as_ref() != Some(&signature) {
                tables.push(PortTable {
                    field: format_ident!("p{}", port.as_u32()),
                    ty: context.path(row.binding()),
                    ports: Vec::new(),
                });
                previous = Some(signature);
            }
            let table = tables.last_mut().expect("port table exists");
            table.ports.push(port);
            port_fields.insert(table.field.clone());
        }
        Self {
            tables,
            port_fields,
        }
    }

    /// Returns the field that owns the selected port.
    pub fn field(&self, port: PortIndex) -> &syn::Ident {
        &self.port_fields[port]
    }

    /// Emits the current-tag port storage type when the profile uses it.
    pub fn current_type(&self, direct_ports: bool) -> Option<TokenStream> {
        let current_fields = self.tables.iter().map(|PortTable { field, ports, ty }| {
            let first = indices::port(ports[0]);
            let length = ports.len();
            quote!(#field: runtime::storage::CurrentPorts<#ty, { #first.as_u32() }, #length>)
        });
        direct_ports.then(|| {
            quote! {
                #[derive(Default)]
                struct CurrentPorts { #(#current_fields,)* }
            }
        })
    }

    /// Emits the capacity check for future generations of a direct port.
    fn generation_projection(&self, direct_ports: bool) -> TokenStream {
        if direct_ports {
            let cases = self.tables.iter().map(|PortTable { field, ports, .. }| {
                let keys = ports.iter().copied().map(indices::port);
                quote!(#(#keys)|* => Some(self.states.current.#field.has_generations(port, count)),)
            });
            quote!(|port, count| match port { #(#cases)* _ => None })
        } else {
            quote!(|_, _| Some(true))
        }
    }

    /// Emits release dispatch for direct port handles.
    pub fn release(&self, direct_ports: bool) -> Option<TokenStream> {
        let cases = self.tables.iter().map(|PortTable { field, ports, .. }| {
            let keys = ports.iter().copied().map(indices::port);
            quote! {
                Some(#(#keys)|*) => {
                    let _released = self.storage.pool.take_current_port(&mut self.states.current.#field, payload);
                    return;
                }
            }
        });
        direct_ports.then(|| {
            quote! {
                match payload.current_port() {
                    #(#cases)*
                    Some(_) => return,
                    None => {}
                }
            }
        })
    }

    /// Emits transfer hooks for typed current-tag output values.
    pub fn publication(&self, context: &RenderContext<'_>) -> Option<TokenStream> {
        if context.routed {
            return None;
        }
        let image = context.image;
        let direct_ports = context.direct_ports;
        let generation_projection = self.generation_projection(direct_ports);
        let store_current_port = direct_ports.then(|| {
            let cases = image.ports().keys().map(|port| {
                let index = port.as_u32();
                let field = self.field(port);
                let key = indices::port(port);
                let variant = format_ident!("P{index}");
                quote! {
                    (#key, Payload::#variant(value)) =>
                        self.storage.pool.set_current_port(&mut self.states.current.#field, port, value)
                            .map_err(Payload::#variant),
                }
            });
            quote! {
                if let Some(port) = _port {
                    return match (port, value) {
                        #(#cases)*
                        (_, value) => Err(value),
                    };
                }
            }
        });

        let take_typed_port = direct_ports.then(|| {
            let cases = image.ports().keys().map(|port| {
                let field = self.field(port);
                let key = indices::port(port);
                let variant = format_ident!("P{}", port.as_u32());
                quote! {
                    (#key, Payload::#variant(value)) =>
                        destination.install(&mut self.storage.pool, &mut self.states.current.#field, value)
                            .map_err(|(error, value)| (error, Payload::#variant(value))),
                }
            });
            quote! {
                fn take_typed_port(
                    &mut self, destination: runtime::storage::CurrentPortDestination<'_>,
                    remaining: usize, reject: impl FnMut(runtime::error::ExecutionError),
                ) -> Result<Option<runtime::storage::CurrentPortPublished>, runtime::error::ExecutionError> {
                    self.storage.staging.publish_port(remaining, destination, |destination, value| {
                        match (destination.port(), value) {
                            #(#cases)*
                            (_, value) => Err((runtime::error::ExecutionError::Invocation, value)),
                        }
                    }, reject).map(Some)
                }
            }
        });
        let retain_single_port = direct_ports.then(|| {
            quote! {
                fn retain_single_port<R>(
                    &self,
                    validate: impl FnOnce(PortIndex) -> Result<R, runtime::error::ExecutionError>,
                ) -> Result<Option<R>, runtime::error::ExecutionError> {
                    self.storage.staging.validate_single_port(&self.storage.pool, #generation_projection, validate)
                }
            }
        });
        Some(quote! {
            #retain_single_port
            #take_typed_port

            fn retain_typed_result(&self) -> Result<bool, runtime::error::ExecutionError> {
                self.storage.staging.validate_retained(&self.storage.pool, #generation_projection)?;
                Ok(true)
            }

            fn take_typed_command(
                &mut self, remaining: usize, reject: impl FnMut(runtime::error::ExecutionError),
            ) -> Result<runtime::execution::invocation::Command, runtime::error::ExecutionError> {
                self.storage.staging.publish_command(remaining, |_port, value| {
                    #store_current_port
                    self.storage.pool.insert(value).map_err(|(_, value)| value)
                }, reject)
            }
        })
    }
}
