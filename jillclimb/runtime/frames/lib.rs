//! Explicit guest call stack. Suspended callers hold flat, copyable cursors.

#![no_std]

/// Keep the admitted frame and its argument source private until transfer.
#[expect(
    clippy::inline_modules,
    reason = "seal the replacement plan in a single-source crate"
)]
mod tail {
    use core::num::NonZeroUsize;

    use super::{
        Activation, Arguments, Budget, CallId, Cancellation, Fault, Frame, FrameStack, Infallible,
        Inputs, Stop, Storage, Value,
    };

    impl<C, S, V, E> FrameStack<'_, C, S, V, E>
    where
        C: Copy,
        S: AsRef<[Frame<C>]> + AsMut<[Frame<C>]>,
        V: AsRef<[Value]> + AsMut<[Value]>,
    {
        /// Plan the new argument window before any provider request. A pure
        /// validation failure never needs storage for a provider error.
        pub(super) async fn replacement<'b>(
            &mut self,
            host: &impl Cancellation,
            context: C,
            registers: usize,
            args: Arguments<'b>,
        ) -> Result<Replacement<'b, C>, Fault<Infallible>> {
            self.budget.poll(host).map_err(Stop::fault)?;
            let (_, parent) = self.parent()?;
            let (first, last, _) = self.active.window(args)?;
            let source = match args {
                Arguments::Values(source) => TailSource::Values(source),
                Arguments::Host(source) => TailSource::Host(source),
                Arguments::Registers { .. } | Arguments::Forward { .. } => {
                    let count = last.checked_sub(first).ok_or(Fault::InvalidState)?;
                    TailSource::Slots { first, count }
                }
            };
            let work = source.len().checked_add(registers).ok_or(Fault::Overflow)?;
            let call_depth = parent
                .call_depth
                .child(super::Window::New(args, registers))?;
            let base = parent.end;
            let end = base.checked_add(work).ok_or(Fault::Overflow)?;
            self.budget.fuel(host, work).await.map_err(Stop::fault)?;
            let capacity =
                self.budget
                    .growth::<Value, _>(self.values.slots.capacity(), end, usize::MAX)?;
            Ok(Replacement {
                call_depth,
                caller: self.active.caller,
                base,
                context: (CallId::new().ok_or(Fault::Overflow)?, context),
                work,
                source,
                capacity,
            })
        }
    }

    pub struct Replacement<'a, C> {
        call_depth: super::CallDepth,
        caller: Option<CallId>,
        context: (CallId, C),
        base: usize,
        work: usize,
        source: TailSource<'a>,
        capacity: usize,
    }

    impl<C> Replacement<'_, C> {
        pub(super) const fn capacity(&self) -> usize {
            self.capacity
        }

        /// Admit one mutable host view. The suspended callers become read-only
        /// before the transfer can start.
        pub(super) fn install(
            self,
            host: &impl Cancellation,
            budget: &mut Budget,
            values: &mut Storage<impl AsRef<[Value]> + AsMut<[Value]>>,
        ) -> Result<Activation<C>, Fault<Infallible>> {
            let slots = values.slots.write()?;
            let (callers, active) = slots
                .split_at_mut_checked(self.base)
                .ok_or(Fault::Capacity)?;
            self.transfer(host, budget, callers, active)
        }

        fn transfer(
            self,
            host: &impl Cancellation,
            budget: &mut Budget,
            callers: &[Value],
            active: &mut [Value],
        ) -> Result<Activation<C>, Fault<Infallible>> {
            let count = self.source.len();
            let (inputs, locals) = active
                .get_mut(..self.work)
                .and_then(|window| window.split_at_mut_checked(count))
                .ok_or(Fault::Capacity)?;
            let args_start = callers.len();
            let start = args_start
                .checked_add(inputs.len())
                .ok_or(Fault::Overflow)?;
            let end = start.checked_add(locals.len()).ok_or(Fault::Overflow)?;
            budget.poll(host).map_err(Stop::fault)?;
            match self.source {
                TailSource::Values(args) => copy(inputs, args),
                TailSource::Host(args) => {
                    for (dst, value) in inputs.iter_mut().zip(args.iter()) {
                        *dst = value;
                    }
                }
                TailSource::Slots { first, count } if first < callers.len() => {
                    let source = callers
                        .get(first..)
                        .and_then(|tail| tail.get(..count))
                        .ok_or(Fault::InvalidState)?;
                    copy(inputs, source);
                }
                TailSource::Slots { first, count } => {
                    let from = first
                        .checked_sub(callers.len())
                        .ok_or(Fault::InvalidState)?;
                    if let Some(offset) = NonZeroUsize::new(from) {
                        let bound = from.checked_add(count).ok_or(Fault::Overflow)?;
                        shift_left(active.get_mut(..bound).ok_or(Fault::Capacity)?, offset);
                    }
                }
            }
            active
                .get_mut(count..self.work)
                .ok_or(Fault::Capacity)?
                .fill(Value::Undefined);
            Ok(Activation {
                call_depth: self.call_depth,
                caller: self.caller,
                context: Some(self.context),
                args_start,
                args_end: start,
                start,
                end,
            })
        }
    }

    enum TailSource<'a> {
        Values(&'a [Value]),
        Host(Inputs<'a>),
        Slots { first: usize, count: usize },
    }

    impl TailSource<'_> {
        const fn len(&self) -> usize {
            match self {
                Self::Values(args) => args.len(),
                Self::Host(args) => args.count(),
                Self::Slots { count, .. } => *count,
            }
        }
    }

    /// The source is always in the suffix after the destination. Once
    /// a slot is written it is unreachable for the rest of the move.
    fn shift_left(mut slots: &mut [Value], offset: NonZeroUsize) {
        let ahead = offset.get().saturating_sub(1);
        while let Some((dst, tail)) = slots.split_first_mut() {
            let Some(src) = tail.get(ahead) else {
                break;
            };
            *dst = *src;
            slots = tail;
        }
    }

    fn copy(inputs: &mut [Value], args: &[Value]) {
        for (dst, src) in inputs.iter_mut().zip(args) {
            *dst = *src;
        }
    }
}

use core::convert::Infallible;
use core::error::Error;
use core::future::Future;
use core::marker::PhantomData;
use core::pin::pin;

use jillclimb_frame_slots::CallId;
use jillclimb_host_value::Inputs;
use jillclimb_policy::{
    Budget, Cancellation, Fault, FrameAdmission, MemoryRefund, Reservation, Resource, Stop, live,
};
use jillclimb_registers::WindowLayout;
use jillclimb_value::Value;

pub use jillclimb_frame_slots::ArgumentSlots;
pub use jillclimb_registers::{RegisterAccess, RegisterBuffer, RegisterHost};

/// Provide exact, exclusive, stable storage for the VM's cursor type.
/// Initial contents are ignored. The VM initializes every slot before use.
pub trait FrameHost<C>: Sync
where
    C: Copy,
{
    type Frames: AsRef<[Frame<C>]> + AsMut<[Frame<C>]> + Send;
    type Error: Error + Send + 'static;

    fn frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Frames, Self::Error>> + Send;
}

/// Select the storage services of an evaluation. A provider is accessed
/// only after budget admission. Preserve its cause in the stack error.
pub trait StackHost<C>: Cancellation + RegisterAccess
where
    C: Copy,
{
    type Callers: FrameHost<C, Error: Into<Self::StackError>>;

    fn frame_provider(&self) -> &Self::Callers;

    /// An optional language-level bound on new guest calls. Resuming a
    /// parked frame and resolving an async operation's own promise are not
    /// new guest calls. A nested job checkpoint can therefore resume above
    /// this depth, but cannot enter another guest call there. All frames,
    /// including internal continuations, still require storage credit.
    ///
    /// A job that makes calls reserves one level of depth before dequeue.
    /// That reservation covers its handler and direct settlement calls
    /// until the job returns, even if the host lowers the limit. Deeper
    /// calls and later jobs consult the current limit.
    fn call_limit(&self) -> Option<usize> {
        None
    }
}

/// Construct a job's bookkeeping frame from its admitted queue context.
/// Selected calls still enter separately and pay for their own frames.
pub trait JobFrame {
    type JobContext;

    fn job(context: Self::JobContext) -> Self;
}

/// Stack type selected at the runtime boundary. Unrelated services have
/// no part in the stored representation.
pub type Stack<'a, H, C> = FrameStack<
    'a,
    C,
    <<H as StackHost<C>>::Callers as FrameHost<C>>::Frames,
    RegisterBuffer<H>,
    <H as RegisterAccess>::StackError,
>;

/// Work selected for immediate dispatch by a live stack.
pub struct Deferred<T>(CallId, T);

/// A returned key is reusable because only a consumed, non-Copy token
/// can return it. Revocation must discard a key the caller might still hold.
struct Selection {
    key: CallId,
    pending: Option<CallId>,
}

/// Stack of one evaluation. The active frame is inline. Deeper calls use
/// two flat, independently supplied buffers. The error type is never stored.
pub struct FrameStack<'a, C, S, V, E> {
    budget: &'a mut Budget,
    active: Activation<C>,
    depth: usize,
    selection: Option<Selection>,
    saved: Storage<S>,
    values: Storage<V>,
    failure: PhantomData<fn() -> E>,
}

impl<'a, C, S, V, E> FrameStack<'a, C, S, V, E>
where
    C: Copy,
    S: AsRef<[Frame<C>]> + AsMut<[Frame<C>]>,
    V: AsRef<[Value]> + AsMut<[Value]>,
{
    pub fn new(budget: &'a mut Budget) -> Self {
        Self {
            budget,
            active: Activation::default(),
            depth: 0,
            selection: None,
            saved: Storage::new(),
            values: Storage::new(),
            failure: PhantomData,
        }
    }

    pub const fn budget(&mut self) -> &mut Budget {
        self.budget
    }

    /// Includes native continuations, even those transparent to call limits.
    pub const fn depth(&self) -> usize {
        self.depth
    }

    pub const fn is_empty(&self) -> bool {
        self.depth == 0
    }

    /// Inspect the inline context without lending registers or revoking work.
    pub const fn active_context(&self) -> Option<&C> {
        match &self.active.context {
            Some((_, context)) => Some(context),
            None => None,
        }
    }

    /// Select work for this activation until the next selection or mutable frame loan.
    pub fn defer<T>(&mut self, value: T) -> Result<Deferred<T>, Fault<E>> {
        let (call, _) = self.active.context.as_ref().ok_or(Fault::InvalidState)?;
        let key = match self.selection {
            Some(Selection { key, pending: None }) => key,
            _ => CallId::new().ok_or(Fault::Overflow)?,
        };
        self.selection = Some(Selection {
            key,
            pending: Some(*call),
        });
        Ok(Deferred(key, value))
    }

    /// Replacement at the same stack depth still invalidates the selection.
    pub fn enter_deferred<T>(&mut self, work: Deferred<T>) -> Result<T, Fault<E>> {
        let (call, _) = self.active.context.as_ref().ok_or(Fault::InvalidState)?;
        let selected = self.selection.as_mut().ok_or(Fault::InvalidState)?;
        if selected.key != work.0 || selected.pending != Some(*call) {
            return Err(Fault::InvalidState);
        }
        selected.pending = None;
        Ok(work.1)
    }

    /// A collector or cursor editor can also rewrite suspended callers.
    const fn revoke_selection(&mut self) {
        if matches!(
            self.selection,
            Some(Selection {
                pending: Some(_),
                ..
            })
        ) {
            self.selection = None;
        }
    }

    pub const fn at_call_limit(&self, limit: usize) -> bool {
        self.active.call_depth.0 >= limit
    }

    /// Charge the same live frame storage for job dispatch as for a call.
    /// A job has no callee, arguments or registers of its own.
    pub fn push_job<H>(
        &mut self,
        host: &H,
        context: C::JobContext,
    ) -> impl Future<Output = Result<(), Fault<E>>>
    where
        C: JobFrame,
        H: StackHost<
                C,
                StackError = E,
                Callers: FrameHost<C, Frames = S>,
                Values: RegisterHost<Registers = V>,
            >,
    {
        self.enter(host, C::job(context), Window::Job, |budget, _, refund| {
            budget.release(live::MemoryBytes, refund)
        })
    }

    /// Push a guest function or a resumable builtin. All growth is charged
    /// while old buffers remain live. Until both requests succeed, the
    /// suspended callers and active frame are unchanged.
    pub fn push<H>(
        &mut self,
        host: &H,
        context: C,
        registers: usize,
        args: Arguments<'_>,
    ) -> impl Future<Output = Result<(), Fault<E>>>
    where
        H: StackHost<
                C,
                StackError = E,
                Callers: FrameHost<C, Frames = S>,
                Values: RegisterHost<Registers = V>,
            >,
    {
        self.enter(
            host,
            context,
            Window::New(args, registers),
            move |budget, added, refund| {
                let (values, registers) = added
                    .split_at_mut_checked(args.inline_count())
                    .ok_or(Fault::Capacity)?;
                match args {
                    Arguments::Values(inputs) => {
                        for (dst, src) in values.iter_mut().zip(inputs) {
                            budget.poll(host).map_err(Stop::fault)?;
                            *dst = *src;
                        }
                    }
                    Arguments::Host(inputs) => {
                        for (dst, src) in values.iter_mut().zip(inputs.iter()) {
                            budget.poll(host).map_err(Stop::fault)?;
                            *dst = src;
                        }
                    }
                    Arguments::Registers { .. } | Arguments::Forward { .. } => {}
                }
                Self::initialize(host, budget, registers)?;
                budget.release(live::MemoryBytes, refund)
            },
        )
    }

    /// Transfer the current frame's charge and storage to a tail call.
    /// Keep every suspended caller intact, including any borrowed arguments.
    pub async fn replace<H>(
        &mut self,
        host: &H,
        context: C,
        registers: usize,
        args: Arguments<'_>,
    ) -> Result<(), Fault<E>>
    where
        H: Cancellation + RegisterAccess<StackError = E, Values: RegisterHost<Registers = V>>,
    {
        let replacement = match pin!(self.replacement(host, context, registers, args)).await {
            Ok(plan) => plan,
            Err(error) => return Err(error.widen()),
        };
        let live = self.active.end;
        let (mut values, mut charge) = pin!(self.values.prepare(
            host,
            self.budget,
            live,
            replacement.capacity(),
            |n| { host.register_provider().registers(n) }
        ))
        .await
        .map_err(|error| error.map_host(Into::into))?;
        let next = replacement
            .install(
                host,
                &mut charge,
                values.as_mut().unwrap_or(&mut self.values),
            )
            .map_err(Fault::widen)?;
        if let Some(values) = values.as_mut() {
            charge.release(live::MemoryBytes, self.values.bytes)?;
            core::mem::swap(&mut self.values, values);
        }
        charge.keep();
        self.active = next;
        drop(values);
        self.budget.poll(host).map_err(Stop::fault)
    }

    /// Transfer one already charged frame from the realm's suspension table.
    /// After storage requests succeed, the synchronous commit fills arguments
    /// followed by registers, consumes the parked image and refunds the given
    /// superseded stack bytes together with the image's storage.
    pub fn resume<H, F>(
        &mut self,
        host: &H,
        context: C,
        layout: WindowLayout,
        commit: F,
    ) -> impl Future<Output = Result<(), Fault<E>>>
    where
        H: StackHost<
                C,
                StackError = E,
                Callers: FrameHost<C, Frames = S>,
                Values: RegisterHost<Registers = V>,
            >,
        F: for<'slot> FnOnce(Resuming<'slot>) -> Result<Restored<'slot>, Fault<E>>,
    {
        self.enter(
            host,
            context,
            Window::Resumed(layout),
            move |budget, slots, refund| {
                let done = commit(Resuming {
                    slots,
                    layout,
                    budget,
                    refund,
                })?;
                done.0.commit();
                Ok(())
            },
        )
    }

    async fn enter<H, F>(
        &mut self,
        host: &H,
        context: C,
        window: Window<'_>,
        commit: F,
    ) -> Result<(), Fault<E>>
    where
        H: StackHost<
                C,
                StackError = E,
                Callers: FrameHost<C, Frames = S>,
                Values: RegisterHost<Registers = V>,
            >,
        F: FnOnce(&mut Budget, &mut [Value], usize) -> Result<(), Fault<E>>,
    {
        let Child {
            next,
            depth,
            mut frame,
            saved_capacity,
        } = match pin!(self.active.admit(
            host,
            self.budget,
            context,
            window,
            StackSize {
                depth: self.depth,
                saved: self.saved.slots.capacity(),
                values: self.values.slots.capacity(),
            },
        ))
        .await
        {
            Ok(child) => child,
            Err(error) => return Err(error.widen()),
        };

        let saved_len = self.depth.saturating_sub(1);
        let (mut saved, mut saved_bytes) = pin!(self.saved.prepare(
            host,
            frame.budget(),
            saved_len,
            saved_capacity,
            |n| host.frame_provider().frames(n),
        ))
        .await
        .map_err(|error| error.map_host(Into::into))?;
        let value_capacity =
            saved_bytes.growth::<Value, _>(self.values.slots.capacity(), next.end, usize::MAX)?;
        let (mut values, mut value_bytes) = pin!(self.values.prepare(
            host,
            &mut saved_bytes,
            self.active.end,
            value_capacity,
            |n| host.register_provider().registers(n),
        ))
        .await
        .map_err(|error| error.map_host(Into::into))?;

        let (added, old_bytes) = self
            .active
            .stage_child(
                self.depth,
                &next,
                self.saved.staged(saved.as_mut()),
                self.values.staged(values.as_mut()),
                || value_bytes.poll(host),
            )
            .map_err(Fault::widen)?;
        value_bytes.poll(host).map_err(Stop::fault)?;
        // Only unused capacity was touched. Commit the transfer before
        // publishing either replacement, with no further host accesses.
        commit(&mut value_bytes, added, old_bytes)?;
        if let Some(saved) = saved.as_mut() {
            core::mem::swap(&mut self.saved, saved);
        }
        if let Some(values) = values.as_mut() {
            core::mem::swap(&mut self.values, values);
        }
        value_bytes.keep();
        saved_bytes.keep();
        frame.keep();
        self.active = next;
        self.depth = depth;
        drop(saved);
        drop(values);
        self.budget.poll(host).map_err(Stop::fault)
    }

    /// Prepare a native operation's work window once its size is known.
    /// Call depth, arguments and suspended frames remain unchanged.
    pub fn prepare<H>(
        &mut self,
        host: &H,
        registers: usize,
    ) -> impl Future<Output = Result<(), Fault<E>>>
    where
        H: Cancellation + RegisterAccess<StackError = E, Values: RegisterHost<Registers = V>>,
    {
        self.expand(host, Expansion::Prepare(registers))
    }

    /// Extend a native work window to a strictly larger total size,
    /// preserving earlier registers and initializing only the added suffix.
    pub fn grow<H>(
        &mut self,
        host: &H,
        registers: usize,
    ) -> impl Future<Output = Result<(), Fault<E>>>
    where
        H: Cancellation + RegisterAccess<StackError = E, Values: RegisterHost<Registers = V>>,
    {
        self.expand(host, Expansion::Grow(registers))
    }

    async fn expand<H>(&mut self, host: &H, request: Expansion) -> Result<(), Fault<E>>
    where
        H: Cancellation + RegisterAccess<StackError = E, Values: RegisterHost<Registers = V>>,
    {
        let (end, capacity) = pin!(self.expansion(host, request))
            .await
            .map_err(Fault::widen)?;
        let start = self.active.end;
        let (mut values, mut charge) = pin!(self.values.prepare(
            host,
            self.budget,
            start,
            capacity,
            |n| host.register_provider().registers(n)
        ))
        .await
        .map_err(|error| error.map_host(Into::into))?;
        let buffer = values.as_mut().unwrap_or(&mut self.values).slots.write()?;
        let window = buffer.get_mut(start..end).ok_or(Fault::Capacity)?;
        Self::initialize(host, &mut charge, window)?;
        if let Some(values) = values.as_mut() {
            charge.release(live::MemoryBytes, self.values.bytes)?;
            core::mem::swap(&mut self.values, values);
        }
        charge.keep();
        self.active.end = end;
        drop(values);
        self.budget.poll(host).map_err(Stop::fault)
    }

    async fn expansion(
        &mut self,
        host: &impl Cancellation,
        request: Expansion,
    ) -> Result<(usize, usize), Fault<Infallible>> {
        self.budget.poll(host).map_err(Stop::fault)?;
        let start = self.active.end;
        if self.active.context.is_none() {
            return Err(Fault::InvalidState);
        }
        let current = start
            .checked_sub(self.active.start)
            .ok_or(Fault::InvalidState)?;
        let added = match request {
            Expansion::Prepare(size) if current == 0 => size,
            Expansion::Grow(size) if size > current => {
                size.checked_sub(current).ok_or(Fault::Overflow)?
            }
            Expansion::Prepare(_) | Expansion::Grow(_) => return Err(Fault::InvalidState),
        };
        let end = start.checked_add(added).ok_or(Fault::Overflow)?;
        self.budget.fuel(host, added).await.map_err(Stop::fault)?;
        let capacity =
            self.budget
                .growth::<Value, _>(self.values.slots.capacity(), end, usize::MAX)?;
        Ok((end, capacity))
    }

    fn initialize(
        host: &impl Cancellation,
        budget: &mut Budget,
        registers: &mut [Value],
    ) -> Result<(), Fault<E>> {
        for register in registers {
            budget.poll(host).map_err(Stop::fault)?;
            *register = Value::Undefined;
        }
        budget.poll(host).map_err(Stop::fault)
    }

    /// Borrow only this frame's registers and read-only arguments.
    pub fn top(&mut self) -> Result<View<'_, C>, Fault<E>> {
        let active = &mut self.active;
        let (call, context) = active.context.as_mut().ok_or(Fault::InvalidState)?;
        let slots = self.values.slots.write()?;
        let (arguments, registers) = jillclimb_frame_slots::split(
            *call,
            slots,
            active.args_start..active.args_end,
            active.start..active.end,
        )
        .ok_or(Fault::Capacity)?;
        if matches!(self.selection, Some(Selection { pending: Some(owner), .. }) if owner == *call)
        {
            self.selection = None;
        }
        Ok(View {
            budget: self.budget,
            context,
            registers,
            arguments,
        })
    }

    /// Lend the frame roots separately so the collector can protect its scratch
    /// charge until all frames have been rewritten.
    pub const fn gc_frames(&mut self) -> (&mut Budget, FrameRoots<'_, C, S, V>) {
        self.revoke_selection();
        (
            self.budget,
            FrameRoots {
                active: &mut self.active,
                depth: self.depth,
                saved: &mut self.saved,
                values: &mut self.values,
            },
        )
    }

    /// Find an execution context through intervening native continuations.
    /// Visit only live frames, from the active one back toward the caller.
    pub fn nearest(
        &mut self,
        host: &impl Cancellation,
        select: impl FnMut(&C) -> bool,
    ) -> Result<Option<&mut C>, Fault<E>> {
        self.revoke_selection();
        let Some(path) = self.find_frame(host, select)? else {
            return Ok(None);
        };
        Ok(Some(path.edit(host).map_err(Fault::widen)?))
    }

    /// Borrow only the original arguments of the nearest matching activation.
    /// Registers and the argument windows of unrelated frames remain private.
    pub fn arguments_of(
        &mut self,
        host: &impl Cancellation,
        select: impl FnMut(&C) -> bool,
    ) -> Result<Option<LiveArguments<'_>>, Fault<E>> {
        let Some(frame) = self.find_frame(host, select)? else {
            return Ok(None);
        };
        let range = frame.arguments().map_err(Fault::widen)?;
        let values = self
            .values
            .slots
            .write()?
            .get(range)
            .ok_or(Fault::Capacity)?;
        Ok(Some(LiveArguments {
            budget: self.budget,
            values,
        }))
    }

    fn find_frame(
        &mut self,
        host: &impl Cancellation,
        mut select: impl FnMut(&C) -> bool,
    ) -> Result<Option<Selected<'_, C>>, Fault<E>> {
        let Some(saved) = self.depth.checked_sub(1) else {
            self.budget.poll(host).map_err(Stop::fault)?;
            return Ok(None);
        };
        let callers = self
            .saved
            .slots
            .write()?
            .get_mut(..saved)
            .ok_or(Fault::Capacity)?;
        let mut frame = &self.active;
        let mut remaining = callers.iter().rev();
        loop {
            self.budget
                .spend(host, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let (_, context) = frame.context.as_ref().ok_or(Fault::InvalidState)?;
            if select(context) {
                break;
            }
            let Some(caller) = remaining.next() else {
                return Ok(None);
            };
            frame = caller.resume(frame).map_err(Fault::widen)?;
        }
        let path = callers.get_mut(remaining.len()..).ok_or(Fault::Capacity)?;
        Ok(Some(Selected {
            budget: self.budget,
            active: &mut self.active,
            path,
        }))
    }

    /// Restore the caller and return the completed cursor. Retain charged
    /// buffer capacity for subsequent calls until the evaluation ends.
    pub fn pop(&mut self) -> Result<C, Fault<E>> {
        let (_, context) = self.active.context.ok_or(Fault::InvalidState)?;
        let (depth, parent) = self.parent().map_err(Fault::widen)?;
        self.budget.release(live::Frames, 1)?;
        self.depth = depth;
        self.active = parent;
        Ok(context)
    }

    /// Save a read-only image of the active frame, then leave it without
    /// refunding its charge. If saving fails or is dropped, the stack is intact.
    pub async fn park<F>(&mut self, save: F) -> Result<C, Fault<E>>
    where
        F: AsyncFnOnce(&mut Budget, C, &[Value], &[Value]) -> Result<(), Fault<E>>,
    {
        let (depth, parent) = self.parent().map_err(Fault::widen)?;
        let view = self.top()?;
        let context = *view.context;
        pin!(save(
            view.budget,
            context,
            view.arguments.values(),
            view.registers
        ))
        .await?;
        self.depth = depth;
        self.active = parent;
        Ok(context)
    }

    fn parent(&mut self) -> Result<(usize, Activation<C>), Fault<Infallible>> {
        let depth = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        let parent = if let Some(slot) = depth.checked_sub(1) {
            let caller = self.saved.slots.write()?.get(slot).ok_or(Fault::Capacity)?;
            *caller.resume(&self.active)?
        } else {
            Activation::default()
        };
        Ok((depth, parent))
    }
}

impl<C, S, V, E> Drop for FrameStack<'_, C, S, V, E> {
    fn drop(&mut self) {
        // Budget latches invalid releases. Cleanup attempts every refund,
        // including if execution stopped or the owning future was dropped.
        let _frames = self.budget.release::<Infallible>(live::Frames, self.depth);
        let _saved = self
            .budget
            .release::<Infallible>(live::MemoryBytes, self.saved.bytes);
        let _values = self
            .budget
            .release::<Infallible>(live::MemoryBytes, self.values.bytes);
    }
}

pub type StackRoots<'a, H, C> =
    FrameRoots<'a, C, <<H as StackHost<C>>::Callers as FrameHost<C>>::Frames, RegisterBuffer<H>>;

/// The stack cannot grow or replace a caller during this walk. Each pass still
/// checks the host's current slices and links before editing registers.
pub struct FrameRoots<'a, C, S, V> {
    active: &'a mut Activation<C>,
    depth: usize,
    saved: &'a mut Storage<S>,
    values: &'a mut Storage<V>,
}

impl<C, S, V> FrameRoots<'_, C, S, V>
where
    C: Copy,
    S: AsRef<[Frame<C>]> + AsMut<[Frame<C>]>,
    V: AsRef<[Value]> + AsMut<[Value]>,
{
    /// A borrowed argument window aliases a caller's registers or arguments.
    /// Rewrite only the storage added by each frame to avoid mapping twice.
    pub fn visit(
        &mut self,
        mut visit: impl FnMut(&mut C, &mut [Value], &mut [Value]) -> Result<(), Fault<Infallible>>,
    ) -> Result<(), Fault<Infallible>> {
        let saved = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        let callers = self
            .saved
            .slots
            .write()?
            .get_mut(..saved)
            .ok_or(Fault::Capacity)?;
        let values = self.values.slots.write()?;
        // Authenticate the whole path on the view we will rewrite. A stale
        // caller must not contribute roots or receive a compacted cursor.
        let mut child = &*self.active;
        for slot in callers.iter().rev() {
            child = slot.resume(child)?;
        }
        // Retire pre-collection copies before the first edit. Only suspension
        // links change, never the call identities of parked argument loans.
        let mut child = &mut *self.active;
        for slot in callers.iter_mut().rev() {
            let (id, caller) = slot.0.as_mut().ok_or(Fault::InvalidState)?;
            *id = CallId::new().ok_or(Fault::Overflow)?;
            child.caller = Some(*id);
            child = caller;
        }
        let mut end = 0;
        let saved = callers.iter_mut().map(|slot| {
            slot.0
                .as_mut()
                .map(|(_, frame)| frame)
                .ok_or(Fault::InvalidState)
        });
        for frame in saved.chain(core::iter::once(Ok(&mut *self.active))) {
            let frame = frame?;
            let (_, context) = frame.context.as_mut().ok_or(Fault::InvalidState)?;
            let [arguments, registers] = values
                .get_disjoint_mut([end..frame.start, frame.start..frame.end])
                .map_err(|_| Fault::Capacity)?;
            visit(context, arguments, registers)?;
            end = frame.end;
        }
        Ok(())
    }
}

pub struct View<'a, C> {
    pub budget: &'a mut Budget,
    pub context: &'a mut C,
    pub registers: &'a mut [Value],
    pub arguments: ArgumentSlots<'a>,
}

pub struct LiveArguments<'a> {
    pub budget: &'a mut Budget,
    pub values: &'a [Value],
}

/// One unpublished window. Check the layout of the actual parked view
/// before copying so equal totals cannot mask a changed boundary.
pub struct Resuming<'slot> {
    budget: &'slot mut Budget,
    refund: usize,
    slots: &'slot mut [Value],
    layout: WindowLayout,
}

impl<'slot> Resuming<'slot> {
    pub const fn budget(&self) -> &Budget {
        self.budget
    }

    pub const fn replaced_bytes(&self) -> usize {
        self.refund
    }

    /// Prepare both refunds. The destination publishes them only when the
    /// callback returns a receipt after retiring the parked image.
    pub fn transfer(
        self,
        host: &impl Cancellation,
        retired_bytes: usize,
        layout: WindowLayout,
        source: &[Value],
    ) -> Result<Restored<'slot>, Fault<Infallible>> {
        if layout != self.layout
            || source.len() != layout.slots()
            || self.slots.len() != source.len()
        {
            return Err(Fault::Capacity);
        }
        for (dst, src) in self.slots.iter_mut().zip(source) {
            self.budget.poll(host).map_err(Stop::fault)?;
            *dst = *src;
        }
        let bytes = retired_bytes
            .checked_add(self.refund)
            .ok_or(Fault::Overflow)?;
        self.budget.poll(host).map_err(Stop::fault)?;
        Ok(Restored(self.budget.memory_refund(bytes)?))
    }
}

/// Completion of one full transfer, scoped to its destination.
pub struct Restored<'slot>(MemoryRefund<'slot>);

#[derive(Clone, Copy, Debug)]
pub enum Arguments<'a> {
    /// Copy externally supplied arguments into the guest stack.
    Values(&'a [Value]),
    /// Copy host arguments whose realm was checked at entry.
    Host(Inputs<'a>),
    /// Borrow consecutive registers of the suspended caller.
    Registers { first: usize, count: usize },
    /// Forward the caller's arguments after skipping a prefix. Missing
    /// arguments, as in `fn.call()`, produce an empty list.
    Forward { skip: usize },
}

impl Arguments<'_> {
    const fn inline_count(self) -> usize {
        match self {
            Self::Values(values) => values.len(),
            Self::Host(inputs) => inputs.count(),
            Self::Registers { .. } | Self::Forward { .. } => 0,
        }
    }
}

/// Opaque host storage slot. Offsets remain valid as the stack grows.
#[derive(Clone, Copy)]
pub struct Frame<C>(Option<(CallId, Activation<C>)>);

impl<C> Frame<C> {
    fn resume(&self, child: &Activation<C>) -> Result<&Activation<C>, Fault<Infallible>> {
        let (id, caller) = self.0.as_ref().ok_or(Fault::InvalidState)?;
        if Some(*id) != child.caller || caller.end > child.start {
            return Err(Fault::InvalidState);
        }
        Ok(caller)
    }
}

impl<C> Default for Frame<C> {
    fn default() -> Self {
        Self(None)
    }
}

/// Keep the admitted path on one host view through the borrow.
struct Selected<'a, C> {
    budget: &'a mut Budget,
    active: &'a mut Activation<C>,
    path: &'a mut [Frame<C>],
}

impl<'a, C> Selected<'a, C> {
    fn arguments(&self) -> Result<core::ops::Range<usize>, Fault<Infallible>> {
        let frame = match self.path.first() {
            Some(slot) => &slot.0.as_ref().ok_or(Fault::InvalidState)?.1,
            None => self.active,
        };
        Ok(frame.args_start..frame.args_end)
    }

    /// Retire old copies of every link back to the inline activation.
    /// Each pair remains consistent if a later poll refuses the edit.
    fn edit(self, host: &impl Cancellation) -> Result<&'a mut C, Fault<Infallible>> {
        let mut frame = self.active;
        for slot in self.path.iter_mut().rev() {
            self.budget.poll(host).map_err(Stop::fault)?;
            let (id, caller) = slot.0.as_mut().ok_or(Fault::InvalidState)?;
            *id = CallId::new().ok_or(Fault::Overflow)?;
            frame.caller = Some(*id);
            frame = caller;
        }
        self.budget.poll(host).map_err(Stop::fault)?;
        let (_, context) = frame.context.as_mut().ok_or(Fault::InvalidState)?;
        Ok(context)
    }
}

#[derive(Clone, Copy)]
struct Activation<C> {
    call_depth: CallDepth,
    caller: Option<CallId>,
    // A caller view can be reissued after mutation. Keep the argument
    // identity with the context even when the caller link changes.
    context: Option<(CallId, C)>,
    args_start: usize,
    args_end: usize,
    start: usize,
    end: usize,
}

impl<C> Activation<C> {
    fn child<E>(&self, context: C, window: Window<'_>) -> Result<Self, Fault<E>> {
        let (args_start, args_end, start, end) = match window {
            Window::Job => (self.end, self.end, self.end, self.end),
            Window::New(args, registers) => {
                let (first, last, start) = self.window(args)?;
                let end = start.checked_add(registers).ok_or(Fault::Overflow)?;
                (first, last, start, end)
            }
            Window::Resumed(layout) => {
                let start = self
                    .end
                    .checked_add(layout.arguments())
                    .ok_or(Fault::Overflow)?;
                let end = self
                    .end
                    .checked_add(layout.slots())
                    .ok_or(Fault::Overflow)?;
                (self.end, start, start, end)
            }
        };
        let call = CallId::new().ok_or(Fault::Overflow)?;
        Ok(Self {
            call_depth: self.call_depth.child(window)?,
            caller: self.context.is_some().then_some(call),
            context: Some((call, context)),
            args_start,
            args_end,
            start,
            end,
        })
    }

    /// Validate a new frame and reserve its depth charge. The guard and
    /// capacity plan have identical lifetimes for pushes and resumptions.
    async fn admit<'a>(
        &self,
        host: &impl Cancellation,
        budget: &'a mut Budget,
        context: C,
        window: Window<'_>,
        size: StackSize,
    ) -> Result<Child<'a, C>, Fault<Infallible>>
    where
        C: Copy,
    {
        let next = self.child(context, window)?;
        let depth = size.depth.checked_add(1).ok_or(Fault::Overflow)?;
        let mut frame = match window {
            Window::Job | Window::New(..) => FrameAdmission::push(budget, host),
            Window::Resumed(_) => FrameAdmission::resume(budget, host, size.depth),
        }
        .map_err(Stop::fault)?;
        let saved_capacity = pin!(next.caller_capacity(host, frame.budget(), self, size)).await?;
        Ok(Child {
            next,
            depth,
            frame,
            saved_capacity,
        })
    }

    /// Charge the new window before choosing a caller capacity. If both
    /// buffers must grow, leave room for the minimum replacement value
    /// buffer. Admission polls the host but cannot raise its storage error.
    async fn caller_capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        parent: &Self,
        size: StackSize,
    ) -> Result<usize, Fault<Infallible>>
    where
        C: Copy,
        H: Cancellation,
    {
        let added = self
            .end
            .checked_sub(parent.end)
            .ok_or(Fault::InvalidState)?;
        budget.fuel(host, added).await.map_err(Stop::fault)?;
        if size.depth <= size.saved {
            return Ok(size.saved);
        }
        let minimum = if self.end > size.values {
            self.end
                .checked_mul(size_of::<Value>())
                .ok_or(Fault::Overflow)?
        } else {
            0
        };
        budget.memory(host, minimum).await.map_err(Stop::fault)?;
        let mut pending = budget
            .reserve_live(host, live::MemoryBytes, minimum)
            .map_err(Stop::fault)?;
        pending.growth::<Frame<C>, _>(size.saved, size.depth, usize::MAX)
    }

    /// Save the caller outside the live range. Lend only the new value
    /// window to the transfer, with the refund due on success.
    fn stage_child<'a, S, V>(
        &self,
        callers: usize,
        next: &Self,
        Staged {
            storage: saved,
            refund: old_saved,
        }: Staged<'_, S>,
        Staged {
            storage: values,
            refund: old_values,
        }: Staged<'a, V>,
        mut poll: impl FnMut() -> Result<(), Stop>,
    ) -> Result<(&'a mut [Value], usize), Fault<Infallible>>
    where
        C: Copy,
        S: AsRef<[Frame<C>]> + AsMut<[Frame<C>]>,
        V: AsRef<[Value]> + AsMut<[Value]>,
    {
        if let Some(last) = callers.checked_sub(1) {
            let slots = saved.slots.write()?;
            // Before retiring the old allocation, check the replacement
            // from the inline caller on the very view we are about to use.
            if old_saved != 0 {
                let mut child = self;
                for frame in slots.get(..last).ok_or(Fault::Capacity)?.iter().rev() {
                    poll().map_err(Stop::fault)?;
                    child = frame.resume(child)?;
                }
            }
            let id = next.caller.ok_or(Fault::InvalidState)?;
            *slots.get_mut(last).ok_or(Fault::Capacity)? = Frame(Some((id, *self)));
        }
        let refund = old_saved.checked_add(old_values).ok_or(Fault::Overflow)?;
        let buffer = values.slots.write()?;
        let added = buffer.get_mut(self.end..next.end).ok_or(Fault::Capacity)?;
        Ok((added, refund))
    }

    fn window<E>(&self, window: Arguments<'_>) -> Result<(usize, usize, usize), Fault<E>> {
        match window {
            Arguments::Values(_) | Arguments::Host(_) => self.inline(window.inline_count()),
            Arguments::Registers { first, count } => {
                let begin = self.start.checked_add(first).ok_or(Fault::Overflow)?;
                let end = begin.checked_add(count).ok_or(Fault::Overflow)?;
                if self.context.is_none() || end > self.end {
                    return Err(Fault::InvalidState);
                }
                Ok((begin, end, self.end))
            }
            Arguments::Forward { skip } => {
                if self.context.is_none() {
                    return Err(Fault::InvalidState);
                }
                let start = self.args_start.saturating_add(skip).min(self.args_end);
                Ok((start, self.args_end, self.end))
            }
        }
    }

    fn inline<E>(&self, count: usize) -> Result<(usize, usize, usize), Fault<E>> {
        let end = self.end.checked_add(count).ok_or(Fault::Overflow)?;
        Ok((self.end, end, end))
    }
}

impl<C> Default for Activation<C> {
    fn default() -> Self {
        Self {
            call_depth: CallDepth(0),
            caller: None,
            context: None,
            args_start: 0,
            args_end: 0,
            start: 0,
            end: 0,
        }
    }
}

/// Unwinding to a saved frame also restores the call depth at that
/// point, even if the callee has run nested jobs.
#[derive(Clone, Copy, Debug)]
struct CallDepth(usize);

impl CallDepth {
    const fn child<E>(self, window: Window<'_>) -> Result<Self, Fault<E>> {
        match window {
            Window::Job => Ok(self),
            Window::New(..) | Window::Resumed(_) => match self.0.checked_add(1) {
                Some(depth) => Ok(Self(depth)),
                None => Err(Fault::Overflow),
            },
        }
    }
}

struct Storage<B> {
    slots: jillclimb_heap_storage::Storage<B>,
    bytes: usize,
}

impl<B> Storage<B> {
    const fn new() -> Self {
        Self {
            slots: jillclimb_heap_storage::Storage::empty(),
            bytes: 0,
        }
    }

    const fn staged<'a>(&'a mut self, replacement: Option<&'a mut Self>) -> Staged<'a, B> {
        if let Some(storage) = replacement {
            Staged {
                storage,
                refund: self.bytes,
            }
        } else {
            Staged {
                storage: self,
                refund: 0,
            }
        }
    }

    async fn prepare<'a, H, T, F, E>(
        &mut self,
        host: &H,
        budget: &'a mut Budget,
        live: usize,
        capacity: usize,
        request: impl FnOnce(usize) -> F + Send,
    ) -> Result<(Option<Self>, Reservation<'a>), Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        T: Copy,
        B: AsRef<[T]> + AsMut<[T]>,
        F: Future<Output = Result<B, E>> + Send,
    {
        if capacity == self.slots.capacity() {
            return Ok((
                None,
                budget
                    .reserve_live(host, live::MemoryBytes, 0)
                    .map_err(Stop::fault)?,
            ));
        }
        budget.fuel(host, live).await.map_err(Stop::fault)?;
        let (buffer, mut charge) =
            pin!(budget.storage(host, capacity, || request(capacity))).await?;
        let bytes = capacity
            .checked_mul(size_of::<T>())
            .ok_or(Fault::Overflow)?;
        let mut next = Self {
            slots: jillclimb_heap_storage::Storage::accepted(buffer, capacity),
            bytes,
        };
        let source = self.slots.write()?.get(..live).ok_or(Fault::Capacity)?;
        let target = next.slots.write()?.get_mut(..live).ok_or(Fault::Capacity)?;
        for (dst, src) in target.iter_mut().zip(source) {
            charge.poll(host).map_err(Stop::fault)?;
            *dst = *src;
        }
        Ok((Some(next), charge))
    }
}

struct Staged<'a, B> {
    storage: &'a mut Storage<B>,
    refund: usize,
}

#[derive(Clone, Copy)]
enum Window<'a> {
    Job,
    New(Arguments<'a>, usize),
    Resumed(WindowLayout),
}

#[derive(Clone, Copy)]
struct StackSize {
    depth: usize,
    saved: usize,
    values: usize,
}

struct Child<'a, C> {
    next: Activation<C>,
    depth: usize,
    frame: FrameAdmission<'a>,
    saved_capacity: usize,
}

#[derive(Clone, Copy)]
enum Expansion {
    Prepare(usize),
    Grow(usize),
}
