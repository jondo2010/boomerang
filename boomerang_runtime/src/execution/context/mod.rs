//! Give callbacks typed access to inputs and command storage.
//!
//! The driver lends each callback a [`Staging`] buffer before it runs.
//! Handwritten callbacks use [`Context`] directly. Generated bindings borrow a [`Writer`] on the executing worker.
//! The driver collects the final typed outputs after the writer expires.
//! The scalar and runtime-compiled adapters use [`Submission`] when each write requires a separate command.
//! Both paths keep values outside the scheduler until the callback returns.

use crate::{error::ExecutionError, sched::lifecycle::StopRequest, time::Tag};
use boomerang_runtime_types::image::*;
use core::{cell::Cell, ops::Deref, time::Duration};
use staging::JournalView;

mod command;
mod staging;
mod submission;

pub use command::{materialize_commands, StagedCommand};
pub use staging::Staging;
pub use submission::{CommandSlots, FixedCommands, Submission};

#[cfg(test)]
mod test;

/// A declaration-derived payload compatibility contract for replacement callbacks.
///
/// Implement this trait on the `Payload` marker in each explicit callback module.
/// `boomerang_codegen` compares these constants with its expected descriptor and callback ABI during application compilation.
pub trait ComponentPayload {
    /// Canonical descriptor fingerprint shared with host metadata.
    const DESCRIPTOR_FINGERPRINT: boomerang_runtime_types::binding::DescriptorFingerprint;
    /// Typed callback ABI, independent from the unchanged legacy descriptor ABI.
    const CALLBACK_ABI: u32;
}

/// An action input, its destination, and its concrete payload conversion.
pub struct ActionRef<'a, T, F> {
    /// Current-tag input, borrowed without cloning.
    value: Option<&'a T>,
    /// Destination fixed by the generated binding.
    action: ActionIndex,
    /// Statically dispatched conversion into the application's payload enum.
    encode: F,
}

impl<'a, T, F> ActionRef<'a, T, F> {
    /// Borrow current input and bind its destination-specific payload conversion.
    pub fn new(value: Option<&'a T>, action: ActionIndex, encode: F) -> Self {
        Self {
            value,
            action,
            encode,
        }
    }
}

/// Presence of a startup or shutdown action in the current invocation.
pub struct LifecycleRef {
    /// Whether the current tag contains this lifecycle event.
    present: bool,
}

impl LifecycleRef {
    /// Construct a lifecycle reference from generated current-tag state.
    pub fn new(present: bool) -> Self {
        Self { present }
    }
    /// Read presence without changing scheduler accounting.
    pub fn is_present<V, const N: usize>(&self, _context: &Context<'_, V, N>) -> bool {
        self.present
    }
}

/// The exact mode transition declared for this callback.
pub struct ModeRef(#[doc = "The callback's exact compiled mode effect."] pub ModeEffectImage);

impl ModeRef {
    /// Stage the declared transition; exhaustion marks the callback as failed.
    pub fn set<V, const N: usize>(&self, context: &mut Context<'_, V, N>) {
        if context.staging.is_full() {
            context.failed = true;
        } else {
            let position = context.staging.next_order();
            context
                .staging
                .append(StagedCommand::Mode(self.0), position);
        }
    }
}

/// Callback context with tag access and typed action, mode, and output operations.
pub struct Context<'a, V, const N: usize> {
    /// Current invocation tag.
    tag: Tag,
    /// Exclusively borrowed command storage.
    staging: &'a mut Staging<V, N>,
    /// A context operation exhausted its bounded output resources.
    failed: bool,
}

impl<'a, V, const N: usize> Context<'a, V, N> {
    /// Borrow command storage exclusively outside scheduler mutation.
    pub fn new(tag: Tag, staging: &'a mut Staging<V, N>) -> Self {
        Self {
            tag,
            staging,
            failed: false,
        }
    }
    /// Return the exact logical invocation tag.
    pub fn get_tag(&self) -> Tag {
        self.tag
    }
    /// Borrow the current action payload without moving scheduler-owned data.
    pub fn get_action_value<'v, T, F>(&self, action: &ActionRef<'v, T, F>) -> Option<&'v T> {
        action.value
    }
    /// Stage an owned action value or return that same value on exhaustion.
    pub fn schedule_action<T, F: Fn(T) -> V>(
        &mut self,
        action: &mut ActionRef<'_, T, F>,
        value: T,
        delay: Option<Duration>,
    ) -> Result<(), (ExecutionError, T)> {
        if self.staging.is_full() {
            self.failed = true;
            return Err((
                ExecutionError::Capacity {
                    resource: "callback staging",
                },
                value,
            ));
        }
        let command = StagedCommand::Schedule {
            action: action.action,
            delay: delay.unwrap_or(Duration::ZERO),
            value: (action.encode)(value),
        };
        let position = self.staging.next_order();
        self.staging.append(command, position);
        Ok(())
    }
    /// Publish an owned port value at this exact position in the callback command order.
    /// Replacing a staged value destroys the previous value outside machine mutation.
    /// Generated bindings collect the final value after the callback returns.
    pub fn set_output<T>(&mut self, output: &mut OutputRef<'_, T>, value: T) {
        output.slot.written = self.staging.next_order();
        output.slot.value = Some(value);
    }
    /// Record the stop request at the current issue position.
    pub fn stop(&mut self, request: StopRequest) -> Result<(), ExecutionError> {
        self.writer().stop(request)
    }
    /// Report whether a context operation failed before callback return.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Reborrow this worker's context until the generated callback returns.
    pub fn writer(&mut self) -> Writer<'_, V> {
        Writer {
            journal: self.staging.view(),
            failed: Cell::from_mut(&mut self.failed),
        }
    }
}

/// One callback-owned port value and its last mutation position.
pub struct OutputSlot<T> {
    /// Owned output value.
    value: Option<T>,
    /// Last publication position within the callback command order.
    written: u64,
}

impl<T> Default for OutputSlot<T> {
    /// Create an empty port output outside scheduler storage.
    fn default() -> Self {
        Self {
            value: None,
            written: 0,
        }
    }
}

impl<T> OutputSlot<T> {
    /// Move the final port output after its typed callback reference returns.
    pub fn take(&mut self) -> Option<(u64, T)> {
        self.value.take().map(|value| (self.written, value))
    }

    /// Bind the destination before the callback borrows its capabilities.
    pub fn writer(&mut self) -> OutputWriter<'_, T> {
        OutputWriter {
            value: Cell::from_mut(&mut self.value),
            written: Cell::from_mut(&mut self.written),
        }
    }
}

/// A typed port output borrowed for exactly one callback.
pub struct OutputRef<'a, T> {
    /// Concrete value kept outside borrowed scheduler inputs.
    slot: &'a mut OutputSlot<T>,
    /// Existing current-tag publication borrowed from the concrete pool.
    borrowed: Option<&'a T>,
}

impl<'a, T> OutputRef<'a, T> {
    /// Bind an output slot without borrowing command storage or order state.
    pub fn new(slot: &'a mut OutputSlot<T>) -> Self {
        Self {
            slot,
            borrowed: None,
        }
    }
}

impl<T> Deref for OutputRef<'_, T> {
    /// Port payload representation visible to authored code.
    type Target = Option<T>;
    /// Borrow the callback-owned staged value.
    fn deref(&self) -> &Self::Target {
        &self.slot.value
    }
}

impl<'a, T> OutputRef<'a, T> {
    /// Bind the prior current-tag value without cloning or moving scheduler ownership.
    pub fn with_input(slot: &'a mut OutputSlot<T>, borrowed: Option<&'a T>) -> Self {
        Self { slot, borrowed }
    }
    /// Read the staged publication, or the prior value when no publication remains staged.
    pub fn as_ref(&self) -> Option<&T> {
        self.slot.value.as_ref().or(self.borrowed)
    }
    /// Return whether a staged or existing value is present.
    pub fn is_some(&self) -> bool {
        self.as_ref().is_some()
    }
    /// Return whether neither a staged nor an existing value is present.
    pub fn is_none(&self) -> bool {
        self.as_ref().is_none()
    }

    /// Remove the staged publication without emitting a scheduler command.
    pub fn clear(&mut self) {
        self.slot.value = None;
    }
}

/// A write-only view of one typed output. Collection requires the exclusive slot again.
pub struct OutputWriter<'a, T> {
    /// Latest value for this destination.
    value: &'a Cell<Option<T>>,
    /// Issue position of the latest write.
    written: &'a Cell<u64>,
}

/// Shared submission for typed callbacks with delayed output collection.
pub struct Writer<'a, V> {
    /// Shared access to this invocation's command slots.
    journal: JournalView<'a, V>,
    /// Report capacity failure even if the callback ignores the error.
    failed: &'a Cell<bool>,
}

impl<V> Writer<'_, V> {
    /// Stage a typed action or return its payload on capacity failure.
    pub fn schedule(&self, action: ActionIndex, delay: Duration, value: V) -> Result<(), V> {
        if self.full() {
            return Err(value);
        }
        self.journal.append(
            StagedCommand::Schedule {
                action,
                delay,
                value,
            },
            self.journal.next_order(),
        );
        Ok(())
    }

    /// Replace the last publication at its new issue position before releasing the prior value.
    pub fn set_output<T>(&self, output: &OutputWriter<'_, T>, value: T) {
        output.written.set(self.journal.next_order());
        drop(output.value.replace(Some(value)));
    }

    /// Stage a lifecycle request in issue order.
    pub fn stop(&self, request: StopRequest) -> Result<(), ExecutionError> {
        if self.full() {
            return Err(ExecutionError::Capacity {
                resource: "callback staging",
            });
        }
        self.journal
            .append(StagedCommand::Stop(request), self.journal.next_order());
        Ok(())
    }

    /// Record exhaustion before returning the rejected command.
    fn full(&self) -> bool {
        let full = self.journal.is_full();
        if full {
            self.failed.set(true);
        }
        full
    }
}
