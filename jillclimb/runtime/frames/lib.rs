//! Explicit guest call stack. Suspended callers hold flat, copyable cursors.

#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::future::Future;
use core::marker::PhantomData;
use core::ops::Range;
use core::pin::pin;

use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Resource, Stop};
use jillclimb_value::Value;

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

/// Stack of one evaluation. The active frame is inline. Deeper calls use
/// two flat, independently supplied buffers. The error type is never stored.
pub struct FrameStack<'a, C, S, V, E> {
    budget: &'a mut Budget,
    active: Frame<C>,
    depth: usize,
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
            active: Frame::default(),
            depth: 0,
            saved: Storage::new(),
            values: Storage::new(),
            failure: PhantomData,
        }
    }

    pub const fn budget(&mut self) -> &mut Budget {
        self.budget
    }

    pub const fn is_empty(&self) -> bool {
        self.depth == 0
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
        self.enter(
            host,
            C::job(context),
            0,
            Window::Job,
            |budget, _, refund| budget.release(Resource::MemoryBytes, refund),
        )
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
            registers,
            Window::New(args),
            move |budget, added, refund| {
                let inputs = if let Arguments::Values(values) = args {
                    values
                } else {
                    &[]
                };
                let (values, registers) = added
                    .split_at_mut_checked(inputs.len())
                    .ok_or(Fault::Capacity)?;
                for (dst, src) in values.iter_mut().zip(inputs) {
                    budget.poll(host).map_err(Stop::fault)?;
                    *dst = *src;
                }
                Self::initialize(host, budget, registers)?;
                budget.release(Resource::MemoryBytes, refund)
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
        let Replacement {
            next,
            source,
            capacity,
        } = match pin!(self.replacement(host, context, registers, args)).await {
            Ok(plan) => plan,
            Err(error) => return Err(error.widen()),
        };
        let live = self.active.end;
        let (mut values, mut charge) =
            pin!(self.values.prepare(host, self.budget, live, capacity, |n| {
                host.register_provider().registers(n)
            }))
            .await
            .map_err(|error| error.map_host(Into::into))?;
        next.stage_tail(
            host,
            &mut charge,
            values.as_mut().unwrap_or(&mut self.values),
            source,
        )
        .map_err(Fault::widen)?;
        if let Some(values) = values {
            charge.release(Resource::MemoryBytes, self.values.bytes)?;
            self.values = values;
        }
        charge.keep();
        self.active = next;
        self.budget.poll(host).map_err(Stop::fault)
    }

    /// Plan the new argument window before any provider request. A pure
    /// validation failure never needs storage for a provider error.
    async fn replacement<'b>(
        &mut self,
        host: &impl Cancellation,
        context: C,
        registers: usize,
        args: Arguments<'b>,
    ) -> Result<Replacement<'b, C>, Fault<Infallible>> {
        self.budget.poll(host).map_err(Stop::fault)?;
        let (_, parent) = self.parent()?;
        let (first, last, _) = self.active.window(Window::New(args))?;
        let count = last.checked_sub(first).ok_or(Fault::InvalidState)?;
        let next = parent.child(context, registers, Window::Resumed(count))?;
        let work = count.checked_add(registers).ok_or(Fault::Overflow)?;
        self.budget.fuel(host, work).await.map_err(Stop::fault)?;
        let capacity =
            self.budget
                .growth::<Value, _>(self.values.capacity, next.end, usize::MAX)?;
        let source = match args {
            Arguments::Values(source) => TailSource::Values(source),
            Arguments::Registers { .. } | Arguments::Forward { .. } => {
                TailSource::Slots(first..last)
            }
        };
        Ok(Replacement {
            next,
            source,
            capacity,
        })
    }

    /// Transfer one already charged frame from the realm's suspension table.
    /// After storage requests succeed, the synchronous commit fills arguments
    /// followed by registers, consumes the parked image and refunds the given
    /// superseded stack bytes together with the image's storage.
    pub fn resume<H, F>(
        &mut self,
        host: &H,
        context: C,
        arguments: usize,
        registers: usize,
        commit: F,
    ) -> impl Future<Output = Result<(), Fault<E>>>
    where
        H: StackHost<
                C,
                StackError = E,
                Callers: FrameHost<C, Frames = S>,
                Values: RegisterHost<Registers = V>,
            >,
        F: FnOnce(&mut Budget, &mut [Value], usize) -> Result<(), Fault<E>>,
    {
        self.enter(host, context, registers, Window::Resumed(arguments), commit)
    }

    async fn enter<H, F>(
        &mut self,
        host: &H,
        context: C,
        registers: usize,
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
            registers,
            window,
            StackSize {
                depth: self.depth,
                saved: self.saved.capacity,
                values: self.values.capacity,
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
            &mut frame,
            saved_len,
            saved_capacity,
            |n| host.frame_provider().frames(n),
        ))
        .await
        .map_err(|error| error.map_host(Into::into))?;
        let value_capacity =
            saved_bytes.growth::<Value, _>(self.values.capacity, next.end, usize::MAX)?;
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
                next.end,
                self.saved.staged(saved.as_mut()),
                self.values.staged(values.as_mut()),
            )
            .map_err(Fault::widen)?;
        value_bytes.poll(host).map_err(Stop::fault)?;
        // Only unused capacity was touched. Commit the transfer before
        // publishing either replacement, with no further host accesses.
        commit(&mut value_bytes, added, old_bytes)?;
        if let Some(saved) = saved {
            self.saved = saved;
        }
        if let Some(values) = values {
            self.values = values;
        }
        value_bytes.keep();
        saved_bytes.keep();
        frame.keep();
        self.active = next;
        self.depth = depth;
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
        let buffer = values.as_mut().unwrap_or(&mut self.values).slots_mut()?;
        let window = buffer.get_mut(start..end).ok_or(Fault::Capacity)?;
        Self::initialize(host, &mut charge, window)?;
        if let Some(values) = values {
            charge.release(Resource::MemoryBytes, self.values.bytes)?;
            self.values = values;
        }
        charge.keep();
        self.active.end = end;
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
        let capacity = self
            .budget
            .growth::<Value, _>(self.values.capacity, end, usize::MAX)?;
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
        let context = active.context.as_mut().ok_or(Fault::InvalidState)?;
        let slots = self.values.slots_mut()?;
        let (earlier, registers) = slots
            .get_mut(..active.end)
            .and_then(|live| live.split_at_mut_checked(active.start))
            .ok_or(Fault::Capacity)?;
        let arguments = earlier
            .get(active.args_start..active.args_end)
            .ok_or(Fault::Capacity)?;
        Ok(View {
            budget: self.budget,
            context,
            registers,
            arguments,
        })
    }

    /// A borrowed argument window aliases a caller's registers or arguments.
    /// Rewrite only the storage added by each frame to avoid mapping twice.
    pub fn gc_frames(
        &mut self,
        mut visit: impl FnMut(&mut C, &mut [Value], &mut [Value]) -> Result<(), Fault<Infallible>>,
    ) -> Result<(), Fault<Infallible>> {
        let saved = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        let callers = self
            .saved
            .slots_mut()?
            .get_mut(..saved)
            .ok_or(Fault::Capacity)?;
        let values = self.values.slots_mut()?;
        let mut end = 0;
        for frame in callers.iter_mut().chain(core::iter::once(&mut self.active)) {
            let context = frame.context.as_mut().ok_or(Fault::InvalidState)?;
            let [arguments, registers] = values
                .get_disjoint_mut([end..frame.start, frame.start..frame.end])
                .map_err(|_| Fault::Capacity)?;
            visit(context, arguments, registers)?;
            end = frame.end;
        }
        Ok(())
    }

    /// Find an execution context through intervening native continuations.
    /// Visit only live frames, from the active one back toward the caller.
    pub fn nearest(
        &mut self,
        host: &impl Cancellation,
        select: impl FnMut(&C) -> bool,
    ) -> Result<Option<&mut C>, Fault<E>> {
        Ok(self
            .find_frame(host, select)?
            .and_then(|frame| frame.context.as_mut()))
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
        let range = frame.args_start..frame.args_end;
        let values = self.values.slots_mut()?.get(range).ok_or(Fault::Capacity)?;
        Ok(Some(LiveArguments {
            budget: self.budget,
            values,
        }))
    }

    fn find_frame(
        &mut self,
        host: &impl Cancellation,
        mut select: impl FnMut(&C) -> bool,
    ) -> Result<Option<&mut Frame<C>>, Fault<E>> {
        let Some(saved) = self.depth.checked_sub(1) else {
            self.budget.poll(host).map_err(Stop::fault)?;
            return Ok(None);
        };
        let callers = self
            .saved
            .slots_mut()?
            .get_mut(..saved)
            .ok_or(Fault::Capacity)?;
        for frame in core::iter::once(&mut self.active).chain(callers.iter_mut().rev()) {
            self.budget
                .spend(host, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let context = frame.context.as_ref().ok_or(Fault::InvalidState)?;
            if select(context) {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }

    /// Restore the caller and return the completed cursor. Retain charged
    /// buffer capacity for subsequent calls until the evaluation ends.
    pub fn pop(&mut self) -> Result<C, Fault<E>> {
        let context = self.active.context.ok_or(Fault::InvalidState)?;
        let (depth, parent) = self.parent().map_err(Fault::widen)?;
        self.budget.release(Resource::Frames, 1)?;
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
        pin!(save(view.budget, context, view.arguments, view.registers)).await?;
        self.depth = depth;
        self.active = parent;
        Ok(context)
    }

    fn parent(&mut self) -> Result<(usize, Frame<C>), Fault<Infallible>> {
        let depth = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        let parent = if let Some(slot) = depth.checked_sub(1) {
            let caller = self.saved.slots_mut()?.get(slot).ok_or(Fault::Capacity)?;
            if caller.context.is_none() || caller.end > self.active.start {
                return Err(Fault::InvalidState);
            }
            *caller
        } else {
            Frame::default()
        };
        Ok((depth, parent))
    }
}

impl<C, S, V, E> Drop for FrameStack<'_, C, S, V, E> {
    fn drop(&mut self) {
        // Budget latches invalid releases. Cleanup attempts every refund,
        // including if execution stopped or the owning future was dropped.
        let _frames = self
            .budget
            .release::<Infallible>(Resource::Frames, self.depth);
        let _saved = self
            .budget
            .release::<Infallible>(Resource::MemoryBytes, self.saved.bytes);
        let _values = self
            .budget
            .release::<Infallible>(Resource::MemoryBytes, self.values.bytes);
    }
}

pub struct View<'a, C> {
    pub budget: &'a mut Budget,
    pub context: &'a mut C,
    pub registers: &'a mut [Value],
    pub arguments: &'a [Value],
}

pub struct LiveArguments<'a> {
    pub budget: &'a mut Budget,
    pub values: &'a [Value],
}

#[derive(Clone, Copy, Debug)]
pub enum Arguments<'a> {
    /// Copy externally supplied arguments into the guest stack.
    Values(&'a [Value]),
    /// Borrow consecutive registers of the suspended caller.
    Registers { first: usize, count: usize },
    /// Forward the caller's arguments after skipping a prefix. Missing
    /// arguments, as in `fn.call()`, produce an empty list.
    Forward { skip: usize },
}

/// Opaque host storage slot. Offsets remain valid as the stack grows.
#[derive(Clone, Copy)]
pub struct Frame<C> {
    call_depth: CallDepth,
    context: Option<C>,
    args_start: usize,
    args_end: usize,
    start: usize,
    end: usize,
}

impl<C> Frame<C> {
    fn child<E>(&self, context: C, registers: usize, window: Window<'_>) -> Result<Self, Fault<E>> {
        let (args_start, args_end, start) = self.window(window)?;
        let end = start.checked_add(registers).ok_or(Fault::Overflow)?;
        Ok(Self {
            call_depth: self.call_depth.child(window)?,
            context: Some(context),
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
        registers: usize,
        window: Window<'_>,
        size: StackSize,
    ) -> Result<Child<'a, C>, Fault<Infallible>>
    where
        C: Copy,
    {
        let charge = match window {
            Window::Job | Window::New(_) => 1,
            Window::Resumed(_) => {
                if budget.used(Resource::Frames) <= size.depth {
                    return Err(Fault::InvalidState);
                }
                0
            }
        };
        let next = self.child(context, registers, window)?;
        let depth = size.depth.checked_add(1).ok_or(Fault::Overflow)?;
        let mut frame = budget
            .reserve_live(host, Resource::Frames, charge)
            .map_err(Stop::fault)?;
        let saved_capacity = pin!(next.caller_capacity(host, &mut frame, self, size)).await?;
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
            .reserve_live(host, Resource::MemoryBytes, minimum)
            .map_err(Stop::fault)?;
        pending.growth::<Self, _>(size.saved, size.depth, usize::MAX)
    }

    /// Save the caller outside the live range. Lend only the new value
    /// window to the transfer, with the refund due on success.
    fn stage_child<'a, S, V>(
        &self,
        callers: usize,
        end: usize,
        Staged {
            storage: saved,
            refund: old_saved,
        }: Staged<'_, S>,
        Staged {
            storage: values,
            refund: old_values,
        }: Staged<'a, V>,
    ) -> Result<(&'a mut [Value], usize), Fault<Infallible>>
    where
        C: Copy,
        S: AsMut<[Self]>,
        V: AsMut<[Value]>,
    {
        if let Some(last) = callers.checked_sub(1) {
            let slots = saved.slots_mut()?;
            *slots.get_mut(last).ok_or(Fault::Capacity)? = *self;
        }
        let refund = old_saved.checked_add(old_values).ok_or(Fault::Overflow)?;
        let buffer = values.slots_mut()?;
        let added = buffer.get_mut(self.end..end).ok_or(Fault::Capacity)?;
        Ok((added, refund))
    }

    /// Recheck both windows in the same mutable view. Size the destination
    /// from the actual source so each move fits, including overlapping tails.
    fn stage_tail<H, B>(
        &self,
        host: &H,
        budget: &mut Budget,
        values: &mut Storage<B>,
        source: TailSource<'_>,
    ) -> Result<(), Fault<Infallible>>
    where
        C: Copy,
        H: Cancellation,
        B: AsMut<[Value]>,
    {
        let slots = values.slots_mut()?;
        let output = slots
            .get_mut(self.args_start..self.end)
            .ok_or(Fault::Capacity)?;
        let count = match &source {
            TailSource::Values(args) => args.len(),
            TailSource::Slots(range) => range.len(),
        };
        let (inputs, locals) = output.split_at_mut_checked(count).ok_or(Fault::Capacity)?;
        budget.poll(host).map_err(Stop::fault)?;
        match source {
            TailSource::Values(args) => {
                for (dst, src) in inputs.iter_mut().zip(args) {
                    *dst = *src;
                }
                locals.fill(Value::Undefined);
            }
            TailSource::Slots(range) => {
                slots.get(range.clone()).ok_or(Fault::Capacity)?;
                // Borrowed arguments end before the replacement frame.
                // All overlapping moves are toward lower addresses.
                if range.start < self.args_start && self.args_start < range.end {
                    return Err(Fault::InvalidState);
                }
                for (from, to) in range.zip(self.args_start..self.start) {
                    let value = *slots.get(from).ok_or(Fault::Capacity)?;
                    *slots.get_mut(to).ok_or(Fault::Capacity)? = value;
                }
                slots
                    .get_mut(self.start..self.end)
                    .ok_or(Fault::Capacity)?
                    .fill(Value::Undefined);
            }
        }
        Ok(())
    }

    fn window<E>(&self, window: Window<'_>) -> Result<(usize, usize, usize), Fault<E>> {
        match window {
            Window::New(Arguments::Values(values)) => self.inline(values.len()),
            Window::Resumed(count) => self.inline(count),
            Window::Job => self.inline(0),
            Window::New(Arguments::Registers { first, count }) => {
                let begin = self.start.checked_add(first).ok_or(Fault::Overflow)?;
                let end = begin.checked_add(count).ok_or(Fault::Overflow)?;
                if self.context.is_none() || end > self.end {
                    return Err(Fault::InvalidState);
                }
                Ok((begin, end, self.end))
            }
            Window::New(Arguments::Forward { skip }) => {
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

impl<C> Default for Frame<C> {
    fn default() -> Self {
        Self {
            call_depth: CallDepth(0),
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
            Window::New(_) | Window::Resumed(_) => match self.0.checked_add(1) {
                Some(depth) => Ok(Self(depth)),
                None => Err(Fault::Overflow),
            },
        }
    }
}

struct Storage<B> {
    buffer: Option<B>,
    capacity: usize,
    bytes: usize,
}

impl<B> Storage<B> {
    const fn new() -> Self {
        Self {
            buffer: None,
            capacity: 0,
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

    fn slots_mut<T, E>(&mut self) -> Result<&mut [T], Fault<E>>
    where
        B: AsMut<[T]>,
    {
        let slots = if let Some(buffer) = &mut self.buffer {
            buffer.as_mut()
        } else {
            &mut []
        };
        if slots.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        Ok(slots)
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
        if capacity == self.capacity {
            return Ok((
                None,
                budget
                    .reserve_live(host, Resource::MemoryBytes, 0)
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
            buffer: Some(buffer),
            capacity,
            bytes,
        };
        let source = self.slots_mut()?.get(..live).ok_or(Fault::Capacity)?;
        let target = next.slots_mut()?.get_mut(..live).ok_or(Fault::Capacity)?;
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
    New(Arguments<'a>),
    Resumed(usize),
}

#[derive(Clone, Copy)]
struct StackSize {
    depth: usize,
    saved: usize,
    values: usize,
}

struct Child<'a, C> {
    next: Frame<C>,
    depth: usize,
    frame: Reservation<'a>,
    saved_capacity: usize,
}

struct Replacement<'a, C> {
    next: Frame<C>,
    source: TailSource<'a>,
    capacity: usize,
}

enum TailSource<'a> {
    Values(&'a [Value]),
    Slots(Range<usize>),
}

#[derive(Clone, Copy)]
enum Expansion {
    Prepare(usize),
    Grow(usize),
}
